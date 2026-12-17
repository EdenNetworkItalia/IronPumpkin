use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};

use pumpkin_util::math::position::BlockPos;
use rustc_hash::FxHashSet;

use crate::tick::{MAX_TICK_DELAY, OrderedTick, SavedTick, ScheduledTick, TickPriority};

pub struct ChunkTickScheduler<T> {
    inner: Mutex<Option<Box<ChunkTickSchedulerInner<T>>>>,
    offset: AtomicUsize,
}

struct ChunkTickSchedulerInner<T> {
    tick_queue: [Vec<OrderedTick<T>>; MAX_TICK_DELAY],
    queued_ticks: FxHashSet<(BlockPos, T)>,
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

<<<<<<< HEAD
        if inner.queued_ticks.insert((position, value)) {
            // A queue holds a delay of up to `u8::MAX`.
            let wait = usize::try_from(delay.clamp(1, i32::from(u8::MAX))).unwrap_or(1);
            let index = (offset + wait - 1) % MAX_TICK_DELAY;
=======
        if inner.queued_ticks.insert((tick.position, tick.value)) {
            // `offset` already points to the slot drained by the next `step_tick()`,
            // so a tick with delay `d >= 1` fires on the `d`-th subsequent step.
            let index = (offset + usize::from(tick.delay.saturating_sub(1))) % MAX_TICK_DELAY;
>>>>>>> upstream/master

            let ticks_overdue = u64::try_from(1 - i64::from(delay.min(1))).unwrap_or_default();
            inner.tick_queue[index].push(OrderedTick {
                ticks_overdue,
                priority,
                sub_tick_order,
                position,
                value,
            });
        }
    }

    pub fn is_scheduled(&self, pos: BlockPos, value: &T) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(|inner| inner.queued_ticks.contains(&(pos, value)))
    }

    pub fn clear_area(&self, min: &BlockPos, max: &BlockPos) {
        let mut inner_guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(inner) = inner_guard.as_mut() else {
            return;
        };

        let contains = |position: &BlockPos| {
            position.0.x >= min.0.x
                && position.0.x < max.0.x
                && position.0.y >= min.0.y
                && position.0.y < max.0.y
                && position.0.z >= min.0.z
                && position.0.z < max.0.z
        };

        for queue in &mut inner.tick_queue {
            queue.retain(|tick| !contains(&tick.position));
        }
        inner.overdue.retain(|(_, tick)| !contains(&tick.position));
        inner
            .queued_ticks
            .retain(|(position, _)| !contains(position));
        let became_empty = inner.queued_ticks.is_empty();

        if became_empty {
            *inner_guard = None;
        }
    }

    pub fn has_ticks(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(|inner| !inner.queued_ticks.is_empty())
    }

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

<<<<<<< HEAD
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
=======
        for i in 0..MAX_TICK_DELAY {
            let index = (offset + i) % MAX_TICK_DELAY;
            res.extend(inner.tick_queue[index].iter().map(|x| ScheduledTick {
                delay: (i + 1) as u8,
                priority: x.priority,
                position: x.position,
                value: x.value,
            }));
>>>>>>> upstream/master
        }
        res.sort_by_key(|(sub_tick_order, _)| *sub_tick_order);
        res.into_iter().map(|(_, tick)| tick).collect()
    }
}

/// Vanilla `LevelChunkTicks.unpack`: the loaded ticks take the sub-tick orders `-n..0` in the
/// order they were saved, so they run before a tick scheduled after the load.
impl<'a, T: std::hash::Hash + Eq + 'static> FromIterator<SavedTick<&'a T>>
    for ChunkTickScheduler<&'a T>
{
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
        }
        scheduler
    }
}

impl<T> Default for ChunkTickScheduler<T> {
    fn default() -> Self {
        Self {
            inner: Mutex::new(None),
            offset: AtomicUsize::new(0),
        }
    }
}

#[cfg(test)]
mod tests {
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
            position: BlockPos::new(x, 0, 0),
            value,
        }
    }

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
    }
}
