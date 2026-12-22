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
//! - Ticking chunk: vanilla `tickCheck`. The chunk is in the block ticking chunks that the
//!   world passes to `Level::get_tick_data`, and its entities are live.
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

use crate::tick::{MAX_SCHEDULED_TICKS_PER_TICK, OrderedTick, ScheduledTick, TickPriority};

/// Scheduled ticks of one chunk, like vanilla `LevelChunkTicks`. See the module docs for the
/// whole flow. Buffers keep their capacity when they drain.
pub struct ChunkTickScheduler<T> {
    inner: Mutex<ChunkTickSchedulerInner<T>>,
}

struct ChunkTickSchedulerInner<T> {
    queue: BinaryHeap<Reverse<OrderedTick<T>>>,
    queued_ticks: FxHashSet<(BlockPos, T)>,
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

        let mut inner = self.lock();
        inner
            .queue
            .retain(|Reverse(tick)| !contains(&tick.position));
        inner.pending.retain(|tick| !contains(&tick.position));
        inner
            .queued_ticks
            .retain(|(position, _)| !contains(position));
    }

    pub fn has_ticks(&self) -> bool {
        !self.lock().queued_ticks.is_empty()
    }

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
    }
}

impl<'a, T: std::hash::Hash + Eq + 'static> FromIterator<ScheduledTick<&'a T>>
    for ChunkTickScheduler<&'a T>
{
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
            position: BlockPos::new(x, 0, 0),
            value,
        }
    }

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
    }
}

#[cfg(test)]
mod delay_tests {
    use pumpkin_data::Block;
    use pumpkin_util::math::position::BlockPos;

    use super::ChunkTickScheduler;
    use crate::tick::{OrderedTick, ScheduledTick, TickPriority};

    const LAMP: &Block = &Block::REDSTONE_LAMP;
    const TORCH: &Block = &Block::REDSTONE_TORCH;

    fn tick(
        x: i32,
        delay: i32,
        priority: TickPriority,
        value: &'static Block,
    ) -> ScheduledTick<&'static Block> {
        ScheduledTick {
            delay,
            priority,
            position: BlockPos::new(x, 0, 0),
            value,
        }
    }

    /// Runs one level tick for a chunk that block ticks, or for one that does not.
    fn step(
        scheduler: &ChunkTickScheduler<&'static Block>,
        now: i64,
        ticking: bool,
    ) -> Vec<OrderedTick<&'static Block>> {
        let mut due = Vec::new();
        if ticking {
            scheduler.due_head(now);
            scheduler.drain_due(now, None, &mut due);
        } else {
            scheduler.advance_clock(now);
        }
        due
    }

    fn columns(due: &[OrderedTick<&'static Block>]) -> Vec<i32> {
        due.iter().map(|t| t.position.0.x).collect()
    }

    /// The number of the step after `now` that runs the tick.
    fn steps_until_run(scheduler: &ChunkTickScheduler<&'static Block>, now: i64) -> Option<i64> {
        (1..=1100).find(|wait| !step(scheduler, now + wait, true).is_empty())
    }

    /// A due tick in a loaded chunk that does not block tick waits, and runs on the first step
    /// that ticks, as vanilla `LevelTicks` runs a tick whose trigger tick has passed.
    #[test]
    fn a_due_tick_waits_while_the_chunk_does_not_tick() {
        let scheduler = ChunkTickScheduler::default();
        scheduler.schedule_tick(&tick(0, 3, TickPriority::Normal, LAMP), 0, 0);
        scheduler.schedule_tick(&tick(1, 20, TickPriority::Normal, LAMP), 0, 1);

        for now in 1..=10 {
            assert!(step(&scheduler, now, false).is_empty());
        }
        assert!(scheduler.is_scheduled(BlockPos::new(0, 0, 0), LAMP));
        let saved: Vec<_> = scheduler
            .to_vec()
            .into_iter()
            .map(|t| (t.position.0.x, t.delay))
            .collect();
        assert_eq!(saved, [(0, -7), (1, 10)]);

        let due = step(&scheduler, 11, true);
        assert_eq!(columns(&due), [0]);
        assert_eq!(due[0].trigger_tick, 3);
        assert!(!scheduler.is_scheduled(BlockPos::new(0, 0, 0), LAMP));
        assert!(scheduler.has_ticks());
    }

    /// Vanilla `ScheduledTick.DRAIN_ORDER`: the earlier trigger tick runs first, whatever the
    /// priority.
    #[test]
    fn an_overdue_tick_runs_before_a_tick_of_a_higher_priority() {
        let scheduler = ChunkTickScheduler::default();
        scheduler.schedule_tick(&tick(0, 1, TickPriority::Low, LAMP), 0, 0);
        scheduler.schedule_tick(&tick(1, 3, TickPriority::Normal, LAMP), 0, 1);
        scheduler.schedule_tick(&tick(2, 3, TickPriority::ExtremelyHigh, TORCH), 0, 2);
        for now in 1..=3 {
            step(&scheduler, now, false);
        }
        assert_eq!(columns(&step(&scheduler, 4, true)), [0, 2, 1]);
    }

    #[test]
    fn clear_area_removes_an_overdue_tick() {
        let scheduler = ChunkTickScheduler::default();
        scheduler.schedule_tick(&tick(0, 1, TickPriority::Normal, LAMP), 0, 0);
        step(&scheduler, 1, false);
        step(&scheduler, 2, false);

        scheduler.clear_area(&BlockPos::new(-1, -1, -1), &BlockPos::new(1, 1, 1));

        assert!(!scheduler.has_ticks());
        assert!(step(&scheduler, 3, true).is_empty());
    }

    /// Vanilla `LevelAccessor.createTick` triggers at `gameTime + delay`, and `ServerLevel.tick`
    /// advances the game time before it runs the ticks due at it. A delay of 0 runs on the next
    /// step.
    #[test]
    fn a_tick_runs_after_its_delay_in_game_ticks() {
        for (delay, expected) in [(0, 1), (1, 1), (2, 2), (5, 5), (255, 255), (1000, 1000)] {
            let scheduler = ChunkTickScheduler::default();
            step(&scheduler, 1, true);
            scheduler.schedule_tick(&tick(0, delay, TickPriority::Normal, LAMP), 1, 0);
            assert_eq!(
                steps_until_run(&scheduler, 1),
                Some(expected),
                "delay {delay}"
            );
        }
    }

    /// Vanilla `LevelChunkTicks.pack` saves the ticks in the order of their sub-tick order, not in
    /// the order of their delay.
    #[test]
    fn saved_ticks_keep_the_order_they_were_scheduled_in() {
        let scheduler = ChunkTickScheduler::default();
        for (x, delay) in [(0, 5), (1, 2), (2, 9), (3, 1)] {
            scheduler.schedule_tick(&tick(x, delay, TickPriority::Normal, LAMP), 0, i64::from(x));
        }
        let saved: Vec<_> = scheduler.to_vec().iter().map(|t| t.position.0.x).collect();
        assert_eq!(saved, [0, 1, 2, 3]);
    }

    /// Vanilla `ScheduledTick.toSavedTick` saves `triggerTick - gameTime`, so a saved and loaded
    /// tick runs at the same game time as one that stayed loaded.
    #[test]
    fn a_saved_tick_keeps_its_remaining_delay() {
        for (delay, left) in [(5, 3), (1000, 998)] {
            let scheduler = ChunkTickScheduler::default();
            scheduler.schedule_tick(&tick(0, delay, TickPriority::Normal, LAMP), 0, 0);
            step(&scheduler, 1, true);
            step(&scheduler, 2, true);

            let saved = scheduler.to_vec();
            assert_eq!(saved[0].delay, left);

            let loaded: ChunkTickScheduler<_> = saved.into_iter().collect();
            assert_eq!(steps_until_run(&loaded, 2), Some(i64::from(left)));
            assert_eq!(steps_until_run(&scheduler, 2), Some(i64::from(left)));
        }
    }

    /// Vanilla `SavedTick.unpack` restores a trigger tick that has passed, so the tick keeps its
    /// place in `DRAIN_ORDER` after a reload.
    #[test]
    fn a_saved_overdue_tick_keeps_its_age() {
        let scheduler = ChunkTickScheduler::default();
        scheduler.schedule_tick(&tick(0, 3, TickPriority::Low, LAMP), 0, 0);
        scheduler.schedule_tick(&tick(1, 6, TickPriority::ExtremelyHigh, LAMP), 0, 1);
        for now in 1..=5 {
            step(&scheduler, now, false);
        }

        let delays: Vec<_> = scheduler.to_vec().iter().map(|t| t.delay).collect();
        assert_eq!(delays, [-2, 1]);

        let loaded: ChunkTickScheduler<_> = scheduler.to_vec().into_iter().collect();
        let due = step(&loaded, 6, true);
        assert_eq!(columns(&due), [0, 1]);
        assert_eq!(due[0].trigger_tick, 3);
        assert_eq!(due[1].trigger_tick, 6);
    }

    /// Vanilla `LevelChunkTicks.unpack` gives the loaded ticks the sub-tick orders `-n..0` in the
    /// order they were saved, so they run before a tick scheduled after the load, and in saved
    /// order.
    #[test]
    fn loaded_ticks_run_in_saved_order_before_a_new_tick() {
        let loaded: ChunkTickScheduler<_> = [
            tick(5, 2, TickPriority::Normal, LAMP),
            tick(3, 2, TickPriority::Normal, LAMP),
        ]
        .into_iter()
        .collect();
        loaded.schedule_tick(&tick(9, 2, TickPriority::Normal, LAMP), 0, 0);

        assert!(step(&loaded, 1, true).is_empty());
        assert_eq!(columns(&step(&loaded, 2, true)), [5, 3, 9]);
    }
}
