//! Scheduled block and fluid ticks, like vanilla `LevelTicks` and `LevelChunkTicks`.
//! Diagram: `scheduler.svg` next to this file.
//!
//! # What is a scheduled tick?
//! A block or fluid asks to be called again after some ticks: "run my
//! `on_scheduled_tick` in 2 ticks". Repeaters, observers, torches, falling sand and
//! flowing water all work this way. Redstone timing depends on *when* and *in which
//! order* these ticks run, so this module copies vanilla's rules exactly.
//!
//! # Terms
//! - `now`: the current level tick, counted by `Level::tick_clock`. It grows by one
//!   every game tick.
//! - `delay`: how many ticks to wait, given by the caller (repeater: 2 per step).
//! - `trigger_tick`: `now + delay`, the absolute tick the tick is due at. Storing the
//!   absolute tick instead of a countdown means nothing has to be decremented each tick.
//! - `priority` ([`TickPriority`](super::TickPriority)): ties between ticks due at the
//!   same tick. Lower runs first. A repeater pointing into a diode that faces another
//!   way uses `ExtremelyHigh`, for example.
//! - `sub_tick_order`: the order ticks were scheduled in, one counter per level. It ties
//!   ticks that have the same trigger tick and priority: first scheduled, first run.
//! - Overdue tick: `trigger_tick < now`. This happens when the chunk stopped ticking for
//!   a while. The tick runs as soon as the chunk ticks again.
//! - Ticking chunk: vanilla `tickCheck`. The chunk is in block ticking range (an entity
//!   ticking chunk from `active_chunks` or the ring around them) and its entities are live.
//!   Entities loaded or unloaded meanwhile count from the start of the next tick on
//!   (`Level::queue_entity_tick_update`), so the block and fluid phases agree, like vanilla.
//!
//! # Main parts
//! - [`ChunkTickScheduler`]: the ticks of one chunk. Every chunk has two, one for blocks
//!   and one for fluids. Inside one mutex it holds:
//!   - `queue`: a min-heap of [`OrderedTick`]s, so the next due tick is always on top.
//!     Sorted by `(trigger_tick, priority, sub_tick_order)`.
//!   - `queued_ticks`: a set of `(position, type)`. Scheduling the same block twice
//!     keeps only the first tick, like vanilla.
//!   - `pending`: ticks loaded from disk. They don't have a `trigger_tick` yet and wait
//!     here until the chunk comes into block ticking range.
//!   - `now`: the last tick this chunk has seen, used to turn `trigger_tick` back into a
//!     delay when saving.
//! - `Level::scheduled_chunks`: the chunks that may have ticks. Each tick only visits
//!   these, not every loaded chunk.
//! - `TickData`: reused buffers holding the ticks due in the current tick.
//!
//! # Important functions
//! - `Level::schedule_block_tick` / `schedule_fluid_tick`: the entry point for blocks.
//!   Takes the next `sub_tick_order`, registers the chunk in `scheduled_chunks` and
//!   calls [`ChunkTickScheduler::schedule_tick`].
//! - `Level::is_block_tick_scheduled` ([`ChunkTickScheduler::is_scheduled`]): "do I
//!   already have a tick waiting?". Observers use it, for example.
//! - `drain_due` takes due ticks until another chunk goes first or the budget runs out.
//! - [`ChunkTickScheduler::start_ticking`]: unpacks `pending` for a chunk in range whose
//!   entities aren't live yet, so its ticks count down but don't run.
//! - [`ChunkTickScheduler::advance_clock`]: only moves `now` for a chunk out of range, so
//!   its saved delays stay correct.
//! - [`ChunkTickScheduler::to_vec`]: the ticks to write to disk.
//! - `Level::get_tick_data`: collects the due block ticks of the level, in vanilla order.
//! - `Level::collect_fluid_ticks`: the same for fluid ticks, once the block ticks ran.
//! - `World::tick_chunks` (pumpkin-core): runs them.
//!
//! # One game tick, step by step (`Level::get_tick_data`)
//! 1. `now` goes up by one.
//! 2. Every chunk in `scheduled_chunks` is visited, sorted by position so the result is
//!    the same every run:
//!    - Chunk is ticking: `due_head` first moves `pending` ticks into the heap. They
//!      get negative `sub_tick_order`s, so they run before ticks scheduled later. Then
//!      it reports the first due tick without removing it.
//!    - Chunk is in range, but its entities aren't live yet: `start_ticking` unpacks
//!      `pending`, so the wait counts as delay, like vanilla `startTickingChunk`.
//!    - Chunk is out of range: `advance_clock` only. Its ticks wait and become overdue.
//! 3. `ChunkTickMerge` combines the ticks of all chunks like vanilla `drainContainers`.
//!    Each chunk keeps its own order, and the chunks take turns by
//!    `(priority, sub_tick_order)` of their next tick. After 65,536 ticks the rest stay queued.
//! 4. `World::tick_chunks` runs the block ticks one at a time (never in parallel; that
//!    would break redstone timing). Then `Level::collect_fluid_ticks` does steps 2 and 3
//!    for the fluid queues, and the fluid ticks run the same way. Collecting them only
//!    now keeps waiting fluid ticks scheduled during the block ticks, like vanilla.
//!    Chunks without ticks left are removed from `scheduled_chunks`.
//!    - A tick is skipped when the block or fluid at its position is no longer the one
//!      that scheduled it.
//!    - `will_block_tick_this_tick` answers "is my tick still coming later in this
//!      game tick?". Repeaters, comparators and torches use it.
//!    - Ticks that run can schedule new ones. Those land in the heap and run in a later
//!      game tick, never in the same one.
//!
//! # Saving and loading
//! - Saving ([`ChunkTickScheduler::to_vec`]): `pending` ticks first, then the heap in
//!   `sub_tick_order` order, each with `t = trigger_tick - now`. `t` is negative for an
//!   overdue tick, exactly like vanilla's saved `t`.
//! - Loading: the ticks go to `pending` with their delay frozen. The chunk is registered
//!   in `scheduled_chunks`. The ticks get their `trigger_tick` when the chunk first
//!   comes into block ticking range (vanilla `unpack`), so time spent unloaded or out of
//!   range doesn't count. Ticks scheduled later count down from the start, as in vanilla.
//! - Saved ticks outside the chunk are dropped (vanilla `filterTickListForChunk`).
//! - Running, skipping or waiting on ticks does not mark the chunk dirty. Like vanilla
//!   (`LevelChunkTicks` never calls `markUnsaved`), the ticks are only written when
//!   something else marks the chunk unsaved, usually the block change a tick makes.
//!   Persistent ticks (`schedule_persistent_block_tick`) are a Pumpkin addition that
//!   marks the chunk dirty when scheduled.
//!
//! # Locks
//! - Always lock in this order: a `loaded_chunks` shard, then `scheduled_chunks`, then
//!   a scheduler. Any other order can deadlock.
//! - The heap and `now` share one mutex, so a save running on another thread sees both
//!   from the same moment.

use std::{
    cmp::Reverse,
    collections::BinaryHeap,
    sync::{Mutex, MutexGuard},
};

use pumpkin_util::math::position::BlockPos;
use rustc_hash::FxHashSet;

<<<<<<< HEAD
use crate::tick::{MAX_TICK_DELAY, OrderedTick, SavedTick, ScheduledTick, TickPriority};
=======
use crate::tick::{MAX_SCHEDULED_TICKS_PER_TICK, OrderedTick, ScheduledTick, TickPriority};
>>>>>>> upstream/master

/// Scheduled ticks of one chunk, like vanilla `LevelChunkTicks`. See the module docs for the
/// whole flow. Buffers keep their capacity when they drain.
pub struct ChunkTickScheduler<T> {
    inner: Mutex<ChunkTickSchedulerInner<T>>,
}

struct ChunkTickSchedulerInner<T> {
    queue: BinaryHeap<Reverse<OrderedTick<T>>>,
    queued_ticks: FxHashSet<(BlockPos, T)>,
<<<<<<< HEAD
    /// The steps since this queue was created.
    step: u64,
    /// Due ticks that wait for the chunk to block tick, with the step at which each became due.
    overdue: Vec<(u64, OrderedTick<T>)>,
}

impl<T> ChunkTickSchedulerInner<T> {
    fn new() -> Box<Self> {
        Box::new(Self {
            tick_queue: std::array::from_fn(|_| Vec::new()),
            queued_ticks: FxHashSet::default(),
            step: 0,
            overdue: Vec::new(),
        })
    }
}

impl<'a, T: std::hash::Hash + Eq> ChunkTickScheduler<&'a T> {
    /// Advances the queue by one game tick and returns the due ticks when `ticking` is true. When
    /// it is false, the due ticks wait, as vanilla `LevelTicks.sortContainersToTick` keeps a
    /// container until `tickCheck` passes; the delay counts while the chunk is loaded.
    pub fn step_tick(&self, ticking: bool) -> Vec<OrderedTick<&'a T>> {
        // Atomic update for the offset
        let current_offset = self.offset.fetch_add(1, Ordering::SeqCst) % MAX_TICK_DELAY;
        let next_offset = (current_offset + 1) % MAX_TICK_DELAY;
        self.offset.store(next_offset, Ordering::SeqCst);

        let mut inner_guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(inner) = inner_guard.as_mut() else {
            return Vec::new();
        };

        let step = inner.step;
        inner.step += 1;
        let due = std::mem::take(&mut inner.tick_queue[current_offset]);
        if !ticking {
            inner
                .overdue
                .extend(due.into_iter().map(|tick| (step, tick)));
            return Vec::new();
        }
        let mut res: Vec<_> = inner
            .overdue
            .drain(..)
            .map(|(due_step, mut tick)| {
                tick.ticks_overdue += step - due_step;
                tick
            })
            .collect();
        res.extend(due);

        if !res.is_empty() {
            for next_tick in &res {
                inner
                    .queued_ticks
                    .remove(&(next_tick.position, next_tick.value));
            }
            if inner.queued_ticks.is_empty() {
                *inner_guard = None;
            }
        }
        res
    }

    pub fn schedule_tick(&self, tick: &ScheduledTick<&'a T>, sub_tick_order: u64) {
        let sub_tick_order = i64::try_from(sub_tick_order).unwrap_or(i64::MAX);
        self.push(
            tick.position,
            tick.value,
            tick.priority,
            i32::from(tick.delay),
            sub_tick_order,
        );
    }

    /// `delay` is the trigger tick minus the game time, as vanilla `SavedTick` has it. The next
    /// step takes slot `offset`. Vanilla `LevelAccessor.createTick` triggers at
    /// `gameTime + delay` and the game time advances before the ticks run, so delay 1 runs on the
    /// next step. A delay of 0 or less is already due and runs on the next step too, with the
    /// age that its trigger tick has then: `1 - delay` ticks.
    fn push(
        &self,
        position: BlockPos,
        value: &'a T,
        priority: TickPriority,
        delay: i32,
        sub_tick_order: i64,
    ) {
        let offset = self.offset.load(Ordering::SeqCst);
        let mut inner_guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let inner = inner_guard.get_or_insert_with(ChunkTickSchedulerInner::new);

        if inner.queued_ticks.insert((position, value)) {
            // A queue holds a delay of up to `u8::MAX`.
            let wait = usize::try_from(delay.clamp(1, i32::from(u8::MAX))).unwrap_or(1);
            let index = (offset + wait - 1) % MAX_TICK_DELAY;

            let ticks_overdue = u64::try_from(1 - i64::from(delay.min(1))).unwrap_or_default();
            inner.tick_queue[index].push(OrderedTick {
                ticks_overdue,
                priority,
                sub_tick_order,
                position,
                value,
            });
=======
    /// Loaded ticks waiting for the level tick, vanilla `LevelChunkTicks.pendingTicks`.
    pending: Vec<ScheduledTick<T>>,
    /// Level tick of the last schedule or step, used to save delays. Under the same lock
    /// as the queue, so a save sees both from the same moment.
    now: i64,
}

impl<T: Copy> ChunkTickSchedulerInner<T> {
    /// Vanilla `LevelChunkTicks.unpack`: loaded ticks run before new ones.
    fn unpack(&mut self, now: i64) {
        if self.pending.is_empty() {
            return;
        }
        let first = -(self.pending.len() as i64);
        for (sub_tick_order, tick) in (first..).zip(self.pending.drain(..)) {
            self.queue.push(Reverse(OrderedTick {
                trigger_tick: now + i64::from(tick.delay),
                priority: tick.priority,
                sub_tick_order,
                position: tick.position,
                value: tick.value,
            }));
        }
    }
}

impl<'a, T: std::hash::Hash + Eq> ChunkTickScheduler<&'a T> {
    fn lock(&self) -> MutexGuard<'_, ChunkTickSchedulerInner<&'a T>> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn due_head(&self, now: i64) -> Option<(TickPriority, i64)> {
        let mut inner = self.lock();
        inner.now = now;
        inner.unpack(now - 1);
        let Reverse(head) = inner.queue.peek()?;
        (head.trigger_tick <= now).then_some((head.priority, head.sub_tick_order))
    }

    /// Vanilla `drainFromCurrentContainer` leaves unselected ticks scheduled for deduplication.
    pub(crate) fn drain_due(
        &self,
        now: i64,
        next_best: Option<(TickPriority, i64)>,
        out: &mut Vec<OrderedTick<&'a T>>,
    ) -> Option<(TickPriority, i64)> {
        let mut inner = self.lock();
        while out.len() < MAX_SCHEDULED_TICKS_PER_TICK {
            let Reverse(head) = inner.queue.peek()?;
            if head.trigger_tick > now {
                break;
            }
            let key = (head.priority, head.sub_tick_order);
            if next_best.is_some_and(|best| key > best) {
                return Some(key);
            }
            let Reverse(tick) = inner.queue.pop()?;
            inner.queued_ticks.remove(&(tick.position, tick.value));
            out.push(tick);
        }
        None
    }

    /// Vanilla `startTickingChunk` for a chunk that may not run its ticks yet: saved ticks
    /// start counting down, nothing runs. Returns whether ticks are left.
    pub fn start_ticking(&self, now: i64) -> bool {
        let mut inner = self.lock();
        inner.now = now;
        inner.unpack(now - 1);
        !inner.queued_ticks.is_empty()
    }

    /// Advances the save clock of a chunk that doesn't tick, without running anything.
    /// Returns whether ticks are left.
    pub fn advance_clock(&self, now: i64) -> bool {
        let mut inner = self.lock();
        inner.now = now;
        !inner.queued_ticks.is_empty()
    }

    pub fn schedule_tick(&self, tick: &ScheduledTick<&'a T>, now: i64, sub_tick_order: i64) {
        let mut inner = self.lock();
        inner.now = inner.now.max(now);
        if inner.queued_ticks.insert((tick.position, tick.value)) {
            inner.queue.push(Reverse(OrderedTick {
                trigger_tick: now + i64::from(tick.delay),
                priority: tick.priority,
                sub_tick_order,
                position: tick.position,
                value: tick.value,
            }));
>>>>>>> upstream/master
        }
    }

    pub fn is_scheduled(&self, pos: BlockPos, value: &T) -> bool {
        self.lock().queued_ticks.contains(&(pos, value))
    }

    pub fn clear_area(&self, min: &BlockPos, max: &BlockPos) {
        let contains = |position: &BlockPos| {
            position.0.x >= min.0.x
                && position.0.x < max.0.x
                && position.0.y >= min.0.y
                && position.0.y < max.0.y
                && position.0.z >= min.0.z
                && position.0.z < max.0.z
        };

<<<<<<< HEAD
        for queue in &mut inner.tick_queue {
            queue.retain(|tick| !contains(&tick.position));
        }
        inner.overdue.retain(|(_, tick)| !contains(&tick.position));
=======
        let mut inner = self.lock();
        inner
            .queue
            .retain(|Reverse(tick)| !contains(&tick.position));
        inner.pending.retain(|tick| !contains(&tick.position));
>>>>>>> upstream/master
        inner
            .queued_ticks
            .retain(|(position, _)| !contains(position));
    }

    pub fn has_ticks(&self) -> bool {
        !self.lock().queued_ticks.is_empty()
    }

<<<<<<< HEAD
    /// The queued ticks as vanilla `LevelChunkTicks.pack` saves them: in sub-tick order, with the
    /// delay left to the trigger tick, which is negative for an overdue tick.
    #[must_use]
    pub fn to_vec(&self) -> Vec<SavedTick<&'a T>> {
        let offset = self.offset.load(Ordering::SeqCst);
        let inner_guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(inner) = inner_guard.as_ref() else {
            return Vec::new();
        };

        // The age of a tick is its age on the next step. A tick that waited has the steps since
        // it was due on top of its age at that time.
        let saved = |tick: &OrderedTick<&'a T>, delay: i64| {
            let delay = delay.clamp(i64::from(i32::MIN), i64::from(i32::MAX));
            (
                tick.sub_tick_order,
                SavedTick {
                    delay: i32::try_from(delay).unwrap_or_default(),
                    priority: tick.priority,
                    position: tick.position,
                    value: tick.value,
                },
            )
        };
        let age = |ticks: u64| i64::try_from(ticks).unwrap_or(i64::MAX);

        let mut res: Vec<_> = inner
            .overdue
            .iter()
            .map(|(due_step, tick)| {
                let overdue = age(tick.ticks_overdue).saturating_add(age(inner.step - due_step));
                saved(tick, 1 - overdue)
            })
            .collect();
        for wait in 1..=u8::MAX {
            let index = (offset + usize::from(wait) - 1) % MAX_TICK_DELAY;
            res.extend(
                inner.tick_queue[index]
                    .iter()
                    .map(|tick| saved(tick, i64::from(wait) - age(tick.ticks_overdue))),
            );
        }
        res.sort_by_key(|(sub_tick_order, _)| *sub_tick_order);
        res.into_iter().map(|(_, tick)| tick).collect()
=======
    /// Ticks to save, with delays from the last known level tick. Vanilla `pack`: pending
    /// ticks first, then the rest in schedule order.
    #[must_use]
    pub fn to_vec(&self) -> Vec<ScheduledTick<&'a T>> {
        let inner = self.lock();
        let now = inner.now;
        let mut ticks: Vec<_> = inner.queue.iter().map(|Reverse(tick)| tick).collect();
        ticks.sort_unstable_by_key(|tick| tick.sub_tick_order);

        let mut res = inner.pending.clone();
        res.extend(ticks.into_iter().map(|tick| ScheduledTick {
            // Like vanilla `SavedTick`: negative when overdue, so the trigger order survives.
            delay: (tick.trigger_tick - now).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
            priority: tick.priority,
            position: tick.position,
            value: tick.value,
        }));
        res
>>>>>>> upstream/master
    }
}

/// Vanilla `LevelChunkTicks.unpack`: the loaded ticks take the sub-tick orders `-n..0` in the
/// order they were saved, so they run before a tick scheduled after the load.
impl<'a, T: std::hash::Hash + Eq + 'static> FromIterator<SavedTick<&'a T>>
    for ChunkTickScheduler<&'a T>
{
<<<<<<< HEAD
    fn from_iter<I: IntoIterator<Item = SavedTick<&'a T>>>(iter: I) -> Self {
        let scheduler = Self::default();
        let ticks: Vec<_> = iter.into_iter().collect();
        if ticks.is_empty() {
            return scheduler;
        }

        scheduler
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_or_insert_with(ChunkTickSchedulerInner::new)
            .queued_ticks
            .reserve(ticks.len());

        let first_order = -i64::try_from(ticks.len()).unwrap_or(i64::MAX);
        for (tick, sub_tick_order) in ticks.into_iter().zip(first_order..) {
            scheduler.push(
                tick.position,
                tick.value,
                tick.priority,
                tick.delay,
                sub_tick_order,
            );
=======
    /// Loaded ticks stay pending until the level tick is known.
    fn from_iter<I: IntoIterator<Item = ScheduledTick<&'a T>>>(iter: I) -> Self {
        let scheduler = Self::default();
        {
            let mut inner = scheduler.lock();
            for tick in iter {
                if inner.queued_ticks.insert((tick.position, tick.value)) {
                    inner.pending.push(tick);
                }
            }
>>>>>>> upstream/master
        }
        scheduler
    }
}

impl<T> Default for ChunkTickScheduler<T> {
    fn default() -> Self {
        Self {
            inner: Mutex::new(ChunkTickSchedulerInner {
                queue: BinaryHeap::new(),
                queued_ticks: FxHashSet::default(),
                pending: Vec::new(),
                now: 0,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
<<<<<<< HEAD
    use pumpkin_data::Block;
    use pumpkin_util::math::position::BlockPos;

    use super::ChunkTickScheduler;
    use crate::tick::{MAX_TICK_DELAY, SavedTick, ScheduledTick, TickPriority};

    const LAMP: &Block = &Block::REDSTONE_LAMP;
    const TORCH: &Block = &Block::REDSTONE_TORCH;

    fn tick(
        x: i32,
        delay: u8,
        priority: TickPriority,
        value: &'static Block,
    ) -> ScheduledTick<&'static Block> {
        ScheduledTick {
            delay,
            priority,
=======
    use super::*;

    static A: u8 = 0;
    static B: u8 = 1;

    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "the scheduler keys on static refs"
    )]
    fn tick(x: i32, delay: i32, value: &'static u8) -> ScheduledTick<&'static u8> {
        ScheduledTick {
            delay,
            priority: TickPriority::Normal,
>>>>>>> upstream/master
            position: BlockPos::new(x, 0, 0),
            value,
        }
    }

<<<<<<< HEAD
    /// A due tick in a loaded chunk that does not block tick waits, and runs on the first step
    /// that ticks, as vanilla `LevelTicks` runs a tick whose trigger tick has passed.
    #[test]
    fn a_due_tick_waits_while_the_chunk_does_not_tick() {
        let scheduler = ChunkTickScheduler::default();
        scheduler.schedule_tick(&tick(0, 3, TickPriority::Normal, LAMP), 0);
        scheduler.schedule_tick(&tick(1, 20, TickPriority::Normal, LAMP), 1);

        for _ in 0..10 {
            assert!(scheduler.step_tick(false).is_empty());
        }
        assert!(scheduler.is_scheduled(BlockPos::new(0, 0, 0), LAMP));
        let saved: Vec<_> = scheduler
            .to_vec()
            .into_iter()
            .map(|t| (t.position.0.x, t.delay))
            .collect();
        assert_eq!(saved, [(0, -7), (1, 10)]);

        let due = scheduler.step_tick(true);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].position, BlockPos::new(0, 0, 0));
        // The tick triggers on step 3 and runs on step 11.
        assert_eq!(due[0].ticks_overdue, 8);
        assert!(!scheduler.is_scheduled(BlockPos::new(0, 0, 0), LAMP));
        assert!(scheduler.has_ticks());
    }

    /// Vanilla `ScheduledTick.DRAIN_ORDER`: the earlier trigger tick runs first, whatever the
    /// priority.
    #[test]
    fn an_overdue_tick_runs_before_a_tick_of_a_higher_priority() {
        let scheduler = ChunkTickScheduler::default();
        scheduler.schedule_tick(&tick(0, 1, TickPriority::Low, LAMP), 0);
        scheduler.schedule_tick(&tick(1, 3, TickPriority::Normal, LAMP), 1);
        scheduler.schedule_tick(&tick(2, 3, TickPriority::ExtremelyHigh, TORCH), 2);
        for _ in 0..3 {
            scheduler.step_tick(false);
        }

        let mut due = scheduler.step_tick(true);
        due.sort_unstable();
        let order: Vec<_> = due.iter().map(|t| t.position.0.x).collect();
        assert_eq!(order, [0, 2, 1]);
    }

    #[test]
    fn clear_area_removes_an_overdue_tick() {
        let scheduler = ChunkTickScheduler::default();
        scheduler.schedule_tick(&tick(0, 1, TickPriority::Normal, LAMP), 0);
        scheduler.step_tick(false);
        scheduler.step_tick(false);

        scheduler.clear_area(&BlockPos::new(-1, -1, -1), &BlockPos::new(1, 1, 1));

        assert!(!scheduler.has_ticks());
        assert!(scheduler.step_tick(true).is_empty());
    }

    fn lamp_tick(delay: u8) -> ScheduledTick<&'static Block> {
        ScheduledTick {
            delay,
            priority: TickPriority::Normal,
            position: BlockPos::new(0, 0, 0),
            value: &Block::REDSTONE_LAMP,
        }
    }

    /// The number of the step that runs the tick, counting from the next step.
    fn steps_until_run(scheduler: &ChunkTickScheduler<&'static Block>) -> Option<usize> {
        (1..=MAX_TICK_DELAY).find(|_| !scheduler.step_tick(true).is_empty())
    }

    /// Vanilla `LevelAccessor.createTick` triggers at `gameTime + delay`, and `ServerLevel.tick`
    /// advances the game time before it runs the ticks due at it. So a tick runs `delay` steps
    /// later, both when it is scheduled between two steps and when a tick of this step schedules
    /// it. A delay of 0 runs on the next step.
    #[test]
    fn a_tick_runs_after_its_delay_in_game_ticks() {
        for (delay, expected) in [(0, 1), (1, 1), (2, 2), (5, 5), (u8::MAX, 255)] {
            let between_steps = ChunkTickScheduler::default();
            between_steps.schedule_tick(&lamp_tick(delay), 0);
            assert_eq!(
                steps_until_run(&between_steps),
                Some(expected),
                "delay {delay}"
            );

            let in_a_step = ChunkTickScheduler::default();
            in_a_step.step_tick(true);
            in_a_step.schedule_tick(&lamp_tick(delay), 0);
            assert_eq!(steps_until_run(&in_a_step), Some(expected), "delay {delay}");
        }
    }

    /// Vanilla `LevelChunkTicks.pack` saves the ticks in the order of their sub-tick order, not in
    /// the order of their delay.
    #[test]
    fn saved_ticks_keep_the_order_they_were_scheduled_in() {
        let scheduler = ChunkTickScheduler::default();
        scheduler.schedule_tick(&tick(0, 5, TickPriority::Normal, LAMP), 0);
        scheduler.schedule_tick(&tick(1, 2, TickPriority::Normal, LAMP), 1);
        scheduler.schedule_tick(&tick(2, 9, TickPriority::Normal, LAMP), 2);
        scheduler.schedule_tick(&tick(3, 1, TickPriority::Normal, LAMP), 3);

        let saved: Vec<_> = scheduler.to_vec().iter().map(|t| t.position.0.x).collect();
        assert_eq!(saved, [0, 1, 2, 3]);
    }

    /// Vanilla `ScheduledTick.toSavedTick` saves `triggerTick - gameTime`, so a saved and loaded
    /// tick runs at the same game time as one that stayed loaded.
    #[test]
    fn a_saved_tick_keeps_its_remaining_delay() {
        let scheduler = ChunkTickScheduler::default();
        scheduler.schedule_tick(&lamp_tick(5), 0);
        scheduler.step_tick(true);
        scheduler.step_tick(true);

        let saved = scheduler.to_vec();
        let delays: Vec<_> = saved.iter().map(|tick| tick.delay).collect();
        assert_eq!(delays, [3]);

        let loaded: ChunkTickScheduler<_> = saved.into_iter().collect();
        assert_eq!(steps_until_run(&loaded), Some(3));
        assert_eq!(steps_until_run(&scheduler), Some(3));
    }

    fn saved(x: i32, delay: i32, priority: TickPriority) -> SavedTick<&'static Block> {
        SavedTick {
            delay,
            priority,
            position: BlockPos::new(x, 0, 0),
            value: LAMP,
        }
    }

    /// Vanilla `ScheduledTick.toSavedTick` saves a negative delay for a tick that missed its
    /// trigger tick, and `SavedTick.unpack` restores that trigger tick, so the tick keeps its
    /// place in `DRAIN_ORDER` after a reload.
    #[test]
    fn a_saved_overdue_tick_keeps_its_age() {
        let scheduler = ChunkTickScheduler::default();
        scheduler.schedule_tick(&tick(0, 3, TickPriority::Low, LAMP), 0);
        scheduler.schedule_tick(&tick(1, 6, TickPriority::ExtremelyHigh, LAMP), 1);
        for _ in 0..5 {
            scheduler.step_tick(false);
        }

        let delays: Vec<_> = scheduler.to_vec().iter().map(|t| t.delay).collect();
        assert_eq!(delays, [-2, 1]);

        let loaded: ChunkTickScheduler<_> = scheduler.to_vec().into_iter().collect();
        let mut due = loaded.step_tick(true);
        due.sort_unstable();
        let order: Vec<_> = due.iter().map(|t| t.position.0.x).collect();
        assert_eq!(order, [0, 1]);
        assert_eq!(due[0].ticks_overdue, 3);
        assert_eq!(due[1].ticks_overdue, 0);
    }

    /// Vanilla `LevelChunkTicks.unpack` gives the loaded ticks the sub-tick orders `-n..0` in the
    /// order they were saved, so they run before a tick scheduled after the load, and in saved
    /// order.
    #[test]
    fn loaded_ticks_run_in_saved_order_before_a_new_tick() {
        let loaded: ChunkTickScheduler<_> = [
            saved(5, 2, TickPriority::Normal),
            saved(3, 2, TickPriority::Normal),
        ]
        .into_iter()
        .collect();
        loaded.schedule_tick(&tick(9, 2, TickPriority::Normal, LAMP), 0);

        loaded.step_tick(true);
        let mut due = loaded.step_tick(true);
        due.sort_unstable();
        let order: Vec<_> = due.iter().map(|t| t.position.0.x).collect();
        assert_eq!(order, [5, 3, 9]);
    }

    /// A queue holds a delay of up to 255 ticks, so a longer saved delay loads as 255.
    #[test]
    fn a_saved_delay_longer_than_the_queue_loads_as_the_longest() {
        let loaded: ChunkTickScheduler<_> =
            std::iter::once(saved(0, 1000, TickPriority::Normal)).collect();
        assert_eq!(steps_until_run(&loaded), Some(255));
=======
    fn step(scheduler: &ChunkTickScheduler<&'static u8>, now: i64) -> Vec<i32> {
        let mut out = Vec::new();
        scheduler.due_head(now);
        scheduler.drain_due(now, None, &mut out);
        out.iter().map(|t| t.position.0.x).collect()
    }

    #[test]
    fn due_ticks_run_in_priority_then_schedule_order() {
        let scheduler = ChunkTickScheduler::default();
        scheduler.schedule_tick(&tick(1, 2, &A), 10, 5);
        scheduler.schedule_tick(&tick(2, 2, &A), 10, 3);
        let mut high = tick(3, 2, &A);
        high.priority = TickPriority::High;
        scheduler.schedule_tick(&high, 10, 9);
        assert!(step(&scheduler, 11).is_empty());
        assert_eq!(step(&scheduler, 12), vec![3, 2, 1]);
        assert!(!scheduler.has_ticks());
    }

    #[test]
    fn a_position_holds_one_tick_per_value() {
        let scheduler = ChunkTickScheduler::default();
        scheduler.schedule_tick(&tick(1, 2, &A), 0, 0);
        scheduler.schedule_tick(&tick(1, 5, &A), 0, 1);
        scheduler.schedule_tick(&tick(1, 5, &B), 0, 2);
        assert!(scheduler.is_scheduled(BlockPos::new(1, 0, 0), &A));
        assert_eq!(step(&scheduler, 2), vec![1]);
        assert!(!scheduler.is_scheduled(BlockPos::new(1, 0, 0), &A));
        assert!(scheduler.is_scheduled(BlockPos::new(1, 0, 0), &B));
    }

    #[test]
    fn overdue_ticks_run_when_the_chunk_ticks_again() {
        let scheduler = ChunkTickScheduler::default();
        scheduler.schedule_tick(&tick(1, 1, &A), 0, 0);
        scheduler.schedule_tick(&tick(2, 3, &A), 0, 1);
        scheduler.schedule_tick(&tick(3, 200, &A), 0, 2);
        scheduler.advance_clock(50);
        assert_eq!(step(&scheduler, 51), vec![1, 2]);
        assert_eq!(scheduler.to_vec()[0].delay, 149);
    }

    #[test]
    fn loaded_ticks_run_before_new_ones_in_saved_order() {
        let saved = ChunkTickScheduler::default();
        saved.schedule_tick(&tick(1, 4, &A), 0, 7);
        saved.schedule_tick(&tick(2, 4, &A), 0, 3);
        saved.schedule_tick(&tick(3, 2, &A), 0, 9);
        let loaded: ChunkTickScheduler<_> = saved.to_vec().into_iter().collect();
        assert!(loaded.is_scheduled(BlockPos::new(1, 0, 0), &A));
        loaded.schedule_tick(&tick(4, 4, &A), 101, 0);
        // Unpacked at 101: tick 3 at 103, ticks 2 and 1 at 105.
        assert!(step(&loaded, 102).is_empty());
        assert_eq!(step(&loaded, 103), vec![3]);
        assert_eq!(step(&loaded, 105), vec![2, 1, 4]);
    }

    #[test]
    fn loaded_ticks_wait_until_the_chunk_ticks() {
        let saved = ChunkTickScheduler::default();
        saved.schedule_tick(&tick(1, 2, &A), 0, 0);
        let loaded: ChunkTickScheduler<_> = saved.to_vec().into_iter().collect();
        assert!(loaded.advance_clock(10));
        assert_eq!(loaded.to_vec()[0].delay, 2);
        assert!(step(&loaded, 11).is_empty());
        assert_eq!(step(&loaded, 12), vec![1]);
    }

    #[test]
    fn trigger_tick_comes_before_priority() {
        // Vanilla `DRAIN_ORDER`: an overdue tick runs before a more urgent one due later.
        let scheduler = ChunkTickScheduler::default();
        scheduler.schedule_tick(&tick(1, 1, &A), 0, 5);
        let mut urgent = tick(2, 2, &A);
        urgent.priority = TickPriority::ExtremelyHigh;
        scheduler.schedule_tick(&urgent, 0, 1);
        scheduler.advance_clock(1);
        assert_eq!(step(&scheduler, 2), vec![1, 2]);
    }

    #[test]
    fn loaded_ticks_block_duplicates_and_save_first() {
        // Vanilla `LevelChunkTicks`: pending ticks count as scheduled and `pack` writes them
        // before the queue.
        let saved = ChunkTickScheduler::default();
        saved.schedule_tick(&tick(1, 4, &A), 0, 0);
        let loaded: ChunkTickScheduler<_> = saved.to_vec().into_iter().collect();
        loaded.schedule_tick(&tick(1, 1, &A), 0, 3);
        loaded.schedule_tick(&tick(2, 1, &A), 0, 4);
        let order: Vec<_> = loaded
            .to_vec()
            .iter()
            .map(|t| (t.position.0.x, t.delay))
            .collect();
        assert_eq!(order, vec![(1, 4), (2, 1)]);
    }

    #[test]
    fn saved_ticks_keep_schedule_order() {
        let saved = ChunkTickScheduler::default();
        saved.schedule_tick(&tick(1, 1, &A), 0, 5);
        saved.schedule_tick(&tick(2, 9, &A), 0, 2);
        let order: Vec<_> = saved.to_vec().iter().map(|t| t.position.0.x).collect();
        assert_eq!(order, vec![2, 1]);
>>>>>>> upstream/master
    }
}
