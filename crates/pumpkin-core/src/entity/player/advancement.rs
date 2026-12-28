mod disk;
pub mod predicate;
mod renames;
pub mod trigger;
mod visibility_evaluator;

use crate::data::advancement_data::AdvancementManager;
use crate::entity::EntityBase;
use crate::entity::player::Player;
use crate::plugin::api::events::player::advancement_progress::{
    AdvancementProgressSnapshot, AdvancementProgressType,
};
use crate::world::snapshot::PrepareError;
use indexmap::IndexMap;
use pumpkin_data::advancement_data::{
    AdvancementNode, AdvancementProgressData, AdvancementRequirement, AdvancementReward, Criteria,
};
use pumpkin_data::{ADVANCEMENT_TREE, Advancement, translation};
use pumpkin_protocol::bedrock::server::text::SText;
use pumpkin_protocol::java::client::play::{
    CSelectAdvancementsTab, CSystemChatMessage, CUpdateAdvancements,
};
use pumpkin_util::identifier::Identifier;
use pumpkin_util::text::TextComponent;
use pumpkin_util::translation::Locale;
use pumpkin_world::data::safe_file::{Replace, keep_unreadable, mark_readable};
use pumpkin_world::data::second_place::{NoPlace, ReadyFile, newest, prepare};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::read;
use std::path::PathBuf;
use std::sync::{Arc, Weak, atomic::Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize, Debug, Default)]
pub struct CriterionProgress(pub Option<SystemTime>);

impl CriterionProgress {
    pub fn grant(&mut self) {
        self.0 = Some(SystemTime::now());
    }

    pub const fn revoke(&mut self) {
        self.0 = None;
    }

    #[must_use]
    pub const fn is_done(&self) -> bool {
        self.0.is_some()
    }
}

/// Represents the progress of a given advancement for a player.
///
/// Tracks whether the advancement has been fully completed. In the future,
/// this will also track specific criteria progress.
#[derive(Debug, Clone, Default)]
pub struct AdvancementProgress {
    /// Indicates the different progress of all criteria currently only a boolean
    pub criteria: HashMap<Arc<str>, CriterionProgress>,
    /// The Requirement for the Advancement to be mark as complete
    pub requirements: AdvancementRequirement,
}

impl AdvancementProgress {
    /// Returns `true` if the advancement is done.
    #[must_use]
    pub fn is_done(&self) -> bool {
        self.requirements.test(|s| self.is_criterion_done(s))
    }

    /// Check if a criterion his mark has complete
    fn is_criterion_done(&self, criterion: &str) -> bool {
        self.criteria
            .get(criterion)
            .is_some_and(CriterionProgress::is_done)
    }

    /// Returns `true` if the advancement has any progress. Currently just returns if it is fully complete.
    #[must_use]
    pub fn has_progress(&self) -> bool {
        for value in self.criteria.values() {
            if value.is_done() {
                return true;
            }
        }
        false
    }

    pub fn grant_progress(&mut self, name: &str) -> bool {
        if let Some(value) = self.criteria.get_mut(name)
            && !value.is_done()
        {
            value.grant();
            true
        } else {
            false
        }
    }

    pub fn revoke_progress(&mut self, name: &str) -> bool {
        if let Some(value) = self.criteria.get_mut(name)
            && value.is_done()
        {
            value.revoke();
            true
        } else {
            false
        }
    }

    pub fn update(&mut self, requirements: AdvancementRequirement) {
        let names = requirements.names();
        self.criteria.retain(|key, _criterion| names.contains(key));
        for name in names {
            self.criteria.entry(name).or_default();
        }
        self.requirements = requirements;
    }

    #[inline]
    pub fn get_remaining_criteria(&self) -> impl Iterator<Item = Arc<str>> {
        self.criteria
            .iter()
            .filter(|&(_id, criterion)| !criterion.is_done())
            .map(|(id, _criterion)| id.clone())
    }

    #[inline]
    pub fn get_completed_criteria(&self) -> impl Iterator<Item = Arc<str>> {
        self.criteria
            .iter()
            .filter(|&(_id, criterion)| criterion.is_done())
            .map(|(id, _criterion)| id.clone())
    }
}

impl Serialize for AdvancementProgress {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let map: HashMap<&Arc<str>, &CriterionProgress> = self
            .criteria
            .iter()
            .filter(|(_key, criteria)| criteria.is_done())
            .collect();
        map.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for AdvancementProgress {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let criteria = HashMap::<Arc<str>, CriterionProgress>::deserialize(deserializer)?;
        Ok(Self {
            criteria,
            requirements: AdvancementRequirement::default(),
        })
    }
}

#[derive(Clone, Default)]
pub struct AdvancementProgressMap {
    pub map: IndexMap<&'static Advancement, AdvancementProgress>,
}

impl AdvancementProgressMap {
    /// Gets a mutable reference to the current progress for a given advancement. Creates the state entry if missing.
    pub fn get_mut_or_start_progress(
        &mut self,
        advancement: &'static Advancement,
    ) -> &mut AdvancementProgress {
        self.map.entry(advancement).or_insert_with(|| {
            let mut progress = AdvancementProgress::default();
            progress.update(AdvancementRequirement::from_const(advancement.requirements));
            progress
        })
    }

    #[inline]
    pub fn clear(&mut self) {
        self.map.clear();
    }

    #[inline]
    pub fn insert(&mut self, advancement: &'static Advancement, progress: AdvancementProgress) {
        self.map.insert(advancement, progress);
    }

    #[must_use]
    #[inline]
    pub fn len(&self) -> usize {
        self.map.len()
    }

    #[must_use]
    #[inline]
    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

/// An active listener for an incomplete advancement criterion.
#[derive(Clone)]
pub struct ActiveCriterionListener {
    pub advancement: &'static Advancement,
    pub criterion: &'static str,
    pub conditions: Arc<predicate::CriterionConditions>,
}

impl std::fmt::Debug for ActiveCriterionListener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActiveCriterionListener")
            .field("advancement", &self.advancement.id)
            .field("criterion", &self.criterion)
            .field("conditions", &self.conditions)
            .finish()
    }
}

static VANILLA_CONDITIONS_CACHE: std::sync::LazyLock<
    HashMap<(&'static Advancement, &'static str), Arc<predicate::CriterionConditions>>,
> = std::sync::LazyLock::new(|| {
    let mut map = HashMap::new();
    for node in &ADVANCEMENT_TREE.nodes_vector {
        for crit in node.value.criteria_definitions {
            let parsed = Arc::new(predicate::CriterionConditions::from(crit.conditions));
            map.insert((node.value, crit.name), parsed);
        }
    }
    map
});

/// Manages a player's collection of advancements.
///
/// This handles saving, loading, and tracking the state of granted / revoked advancements.
pub struct PlayerAdvancement {
    pub progress: AdvancementProgressMap,
    pub is_first_packet: bool,
    pub roots_to_update: HashSet<&'static AdvancementNode>,
    pub visible: HashSet<&'static Advancement>,
    pub progress_changed: HashSet<&'static Advancement>,
    pub manager: Arc<AdvancementManager>,
    pub path: PathBuf,
    load_failed: bool,
    unloaded_progress: BTreeMap<Identifier, disk::Progress>,
    pub last_selected_tab: Option<&'static Advancement>,
    /// A weak reference to the player who owns these advancements.
    pub player: Weak<Player>,
    /// Active criteria listeners keyed by trigger identifier (e.g. `minecraft:inventory_changed`).
    pub active_listeners: HashMap<&'static str, Vec<ActiveCriterionListener>>,
    /// The criterion changes that wait for `AdvancementEventAdvancementProgressEvent`, which
    /// fires after the caller released the lock of this state. Only filled while a handler
    /// listens.
    pending_progress: Vec<ProgressNotice>,
}

/// A criterion change that `AdvancementEventAdvancementProgressEvent` reports after the lock.
struct ProgressNotice {
    advancement: &'static Advancement,
    criterion: String,
    progress_type: AdvancementProgressType,
    progress: AdvancementProgressSnapshot,
}

/// The state changes produced by awarding an advancement criterion.
///
/// Completion side effects are deliberately deferred until after the caller releases the
/// player's advancement lock.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[must_use]
pub struct AdvancementAward {
    awarded: bool,
    completed: bool,
}

impl AdvancementAward {
    #[must_use]
    pub const fn awarded(self) -> bool {
        self.awarded
    }

    pub const fn combine(self, other: Self) -> Self {
        Self {
            awarded: self.awarded || other.awarded,
            completed: self.completed || other.completed,
        }
    }
}

/// Errors that can occur when saving or loading advancement data.
#[derive(Debug, thiserror::Error)]
pub enum AdvancementDataError {
    #[error("IO error: {0}")]
    Io(std::io::Error),
    #[error("JSON error: {0}")]
    Json(serde_json::Error),
    #[error("Unsupported advancement data version: {0}")]
    Version(i32),
    #[error(transparent)]
    NoPlace(#[from] NoPlace),
}

impl From<AdvancementDataError> for PrepareError {
    fn from(error: AdvancementDataError) -> Self {
        match error {
            AdvancementDataError::NoPlace(error) => Self::NoPlace(error),
            error => Self::Other(error.to_string()),
        }
    }
}

/// The progress of one moment, for its write.
#[derive(Clone)]
pub struct AdvancementsCopy {
    path: PathBuf,
    records: BTreeMap<Identifier, disk::Progress>,
}

impl AdvancementsCopy {
    /// The first half of the write: the file changes in [`ReadyFile::put_in_place`].
    pub(crate) fn prepare(self) -> Result<ReadyFile, AdvancementDataError> {
        let json = disk::encode(self.records)?.into_bytes();
        Ok(prepare(&self.path, json, Replace::InOneStep, Ok(()))?)
    }
}

impl PlayerAdvancement {
    /// Creates a new instance of `PlayerAdvancement`.
    #[must_use]
    pub fn new(manager: Arc<AdvancementManager>, uuid: Uuid) -> Self {
        let mut pa = Self {
            progress: AdvancementProgressMap::default(),
            path: manager.advancement_path.join(format!("{uuid}.json")),
            load_failed: false,
            unloaded_progress: BTreeMap::new(),
            manager,
            player: Weak::new(),
            is_first_packet: true,
            roots_to_update: HashSet::default(),
            visible: HashSet::default(),
            progress_changed: HashSet::default(),
            last_selected_tab: None,
            active_listeners: HashMap::default(),
            pending_progress: Vec::new(),
        };
        pa.register_all_listeners();
        pa
    }

    /// Associates the `PlayerAdvancement` data with the given player.
    pub fn set_player(&mut self, player: &Arc<Player>) {
        self.player = Arc::downgrade(player);
    }

    /// Registers active listeners for all incomplete criteria across all advancements.
    pub fn register_all_listeners(&mut self) {
        self.active_listeners.clear();
        for node in &ADVANCEMENT_TREE.nodes_vector {
            self.register_listeners(node.value);
        }
    }

    /// Registers listeners for any incomplete criteria of the given advancement.
    pub fn register_listeners(&mut self, advancement: &'static Advancement) {
        if !self.manager.enabled {
            return;
        }
        if let Some(progress) = self.progress.map.get(advancement) {
            if !progress.is_done() {
                for criterion_def in advancement.criteria_definitions {
                    if !progress.is_criterion_done(criterion_def.name) {
                        let conditions = VANILLA_CONDITIONS_CACHE
                            .get(&(advancement, criterion_def.name))
                            .cloned()
                            .unwrap_or_else(|| {
                                Arc::new(predicate::CriterionConditions::from(
                                    criterion_def.conditions,
                                ))
                            });
                        self.active_listeners
                            .entry(criterion_def.trigger)
                            .or_default()
                            .push(ActiveCriterionListener {
                                advancement,
                                criterion: criterion_def.name,
                                conditions,
                            });
                    }
                }
            }
        } else {
            // Not in progress map means 0 criteria completed: register all criteria
            for criterion_def in advancement.criteria_definitions {
                let conditions = VANILLA_CONDITIONS_CACHE
                    .get(&(advancement, criterion_def.name))
                    .cloned()
                    .unwrap_or_else(|| {
                        Arc::new(predicate::CriterionConditions::from(
                            criterion_def.conditions,
                        ))
                    });
                self.active_listeners
                    .entry(criterion_def.trigger)
                    .or_default()
                    .push(ActiveCriterionListener {
                        advancement,
                        criterion: criterion_def.name,
                        conditions,
                    });
            }
        }
    }

    /// Unregisters listeners for completed criteria or for a completed advancement.
    pub fn unregister_listeners(&mut self, advancement: &'static Advancement) {
        let Some(progress) = self.progress.map.get(advancement) else {
            return;
        };
        let adv_done = progress.is_done();
        for criterion_def in advancement.criteria_definitions {
            if (adv_done || progress.is_criterion_done(criterion_def.name))
                && let Some(listeners) = self.active_listeners.get_mut(criterion_def.trigger)
            {
                listeners.retain(|l| {
                    !(l.advancement == advancement && l.criterion == criterion_def.name)
                });
            }
        }
    }

    /// Unregisters a single criterion listener for the given advancement.
    pub fn unregister_criterion_listener(
        &mut self,
        advancement: &'static Advancement,
        criterion: &str,
    ) {
        if let Some(criterion_def) = advancement.get_criterion(criterion) {
            if let Some(listeners) = self.active_listeners.get_mut(criterion_def.trigger) {
                listeners.retain(|l| !(l.advancement == advancement && l.criterion == criterion));
            }
        } else {
            for listeners in self.active_listeners.values_mut() {
                listeners.retain(|l| !(l.advancement == advancement && l.criterion == criterion));
            }
        }
    }

    /// Returns whether advancement saving is enabled for this player.
    #[must_use]
    #[inline]
    pub fn is_save_enabled(&self) -> bool {
        self.manager.save_enabled
    }

    ///reload the advancements from the file
    pub fn reload(&mut self) -> Result<(), AdvancementDataError> {
        self.active_listeners.clear();
        self.progress.clear();
        self.visible.clear();
        self.roots_to_update.clear();
        self.progress_changed.clear();
        self.is_first_packet = true;
        self.last_selected_tab = None;
        self.load()
    }

    /// The progress of this moment, for its write. `None` when nothing may be saved.
    pub(crate) fn copy_for_save(&self) -> Option<AdvancementsCopy> {
        if !self.is_save_enabled() || self.load_failed {
            return None;
        }
        let mut records = self.unloaded_progress.clone();
        for (&advancement, progress) in &self.progress.map {
            if !progress.has_progress() && !records.contains_key(&advancement.id) {
                continue;
            }
            let entry = records.entry(advancement.id.clone()).or_default();
            entry
                .criteria
                .extend(progress.criteria.iter().filter_map(|(name, criterion)| {
                    criterion.0.map(|date| (name.clone(), disk::Date(date)))
                }));
            entry.done = progress.is_done();
        }
        Some(AdvancementsCopy {
            path: self.path.clone(),
            records,
        })
    }

    /// Saves the player's advancement progress to disk as JSON.
    pub async fn save(&self) -> Result<(), AdvancementDataError> {
        let Some(copy) = self.copy_for_save() else {
            return Ok(());
        };
        let write = move || {
            let error = copy.prepare()?.put_in_place()?;
            error.map_or(Ok(()), |error| {
                Err(AdvancementDataError::Io(std::io::Error::other(error)))
            })
        };
        tokio::task::spawn_blocking(write)
            .await
            .map_err(|err| AdvancementDataError::Io(err.into()))?
    }

    /// Loads the player's advancement progress from disk.
    pub fn load(&mut self) -> Result<(), AdvancementDataError> {
        if !self.is_save_enabled() {
            self.register_all_listeners();
            return Ok(());
        }

        // Don't replace data we couldn't read or understand.
        self.load_failed = true;
        let path = newest(&self.path, Replace::InOneStep).map_err(AdvancementDataError::Io)?;
        let json = match read(&path) {
            Ok(json) => json,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                self.load_failed = false;
                self.unloaded_progress.clear();
                self.register_all_listeners();
                return Ok(());
            }
            Err(error) => return Err(AdvancementDataError::Io(error)),
        };

        let loaded_data = match disk::decode(&json) {
            Ok(loaded_data) => loaded_data,
            Err(error) => {
                if let AdvancementDataError::Json(cause) = &error {
                    keep_unreadable(&path, cause);
                }
                return Err(error);
            }
        };
        mark_readable(&path);
        self.use_records(loaded_data);
        Ok(())
    }

    /// Takes the progress that waits since the last leave of the player.
    pub(crate) fn load_copy(&mut self, copy: AdvancementsCopy) {
        self.use_records(copy.records);
    }

    fn use_records(&mut self, loaded_data: BTreeMap<Identifier, disk::Progress>) {
        self.load_failed = false;
        self.progress.clear();
        self.unloaded_progress.clear();
        for (id, mut record) in loaded_data {
            if let Some(advancement) = Advancement::from_minecraft_name(&id.to_string()) {
                let mut progress = AdvancementProgress::default();
                progress.update(AdvancementRequirement::from_const(advancement.requirements));
                record.criteria.retain(|name, date| {
                    if let Some(criterion) = progress.criteria.get_mut(name) {
                        criterion.0 = Some(date.0);
                        false
                    } else {
                        true
                    }
                });
                if !record.criteria.is_empty() {
                    self.unloaded_progress.insert(id, record);
                }
                self.progress.insert(advancement, progress);
                self.progress_changed.insert(advancement);
                self.mark_for_visibility_update(advancement);
            } else {
                self.unloaded_progress.insert(id, record);
            }
        }
        self.register_all_listeners();
    }

    fn mark_for_visibility_update(&mut self, advancement: &'static Advancement) {
        let node = ADVANCEMENT_TREE.get_node_from_id(&advancement.id);
        if let Some(node) = node {
            self.roots_to_update.insert(node.root());
        }
    }

    fn update_tree_visibility(
        &mut self,
        root: &AdvancementNode,
        added: &mut Vec<&'static Advancement>,
        removed: &mut Vec<Identifier>,
    ) {
        visibility_evaluator::evaluate_visibility(
            root,
            self,
            &mut |player_advancement, node| {
                player_advancement
                    .progress
                    .get_mut_or_start_progress(node.value)
                    .is_done()
            },
            &mut move |player_advancement, node, should_be_visible| {
                let advancement = node.value;
                if should_be_visible {
                    if player_advancement.visible.insert(advancement) {
                        added.push(advancement);
                        if player_advancement.progress.map.contains_key(advancement) {
                            player_advancement.progress_changed.insert(advancement);
                        }
                    }
                } else if player_advancement.visible.remove(advancement) {
                    removed.push(advancement.id.clone());
                }
            },
        );
    }

    /// Flushes any pending advancement state down to the client.
    pub fn flush_dirty(&mut self, player: &Player, show_advancement: bool) {
        if !self.manager.enabled {
            return;
        }
        if self.is_first_packet
            || !self.roots_to_update.is_empty()
            || !self.progress_changed.is_empty()
        {
            let mut progress: HashMap<Identifier, &AdvancementProgress> = HashMap::new();
            let mut added: Vec<&Advancement> = Vec::new();
            let mut removed: Vec<Identifier> = Vec::new();
            for root in self.roots_to_update.clone() {
                self.update_tree_visibility(root, &mut added, &mut removed);
            }
            self.roots_to_update.clear();
            for advancement in &self.progress_changed {
                if self.visible.contains(advancement) {
                    progress.insert(advancement.id.clone(), &self.progress.map[advancement]);
                }
            }
            self.progress_changed.clear();
            if !progress.is_empty() || !added.is_empty() || !removed.is_empty() {
                let parsed_progress: Vec<AdvancementProgressData> = progress
                    .into_iter()
                    .map(|(key, val)| AdvancementProgressData {
                        id: key,
                        progress: val
                            .criteria
                            .iter()
                            .map(|(key, val)| Criteria {
                                criterion_id: key.clone(),
                                achieve_date: val.0.map(|time| {
                                    time.duration_since(UNIX_EPOCH)
                                        .map_or(0, |d| d.as_millis() as i64)
                                }),
                            })
                            .collect(),
                    })
                    .collect();
                player.try_send_client_packet(&CUpdateAdvancements::new(
                    self.is_first_packet,
                    added,
                    parsed_progress,
                    removed,
                    show_advancement,
                ));
            }
        }
        self.is_first_packet = false;
    }

    /// Grants the rewards (like experience) associated with completing an advancement.
    pub fn grant_reward(player: &Arc<Player>, reward: &'static AdvancementReward) {
        player.add_experience_points(reward.experience);
    }

    /// Keeps a criterion change for `AdvancementEventAdvancementProgressEvent` when a handler
    /// listens, with the progress after the change.
    fn note_progress(
        &mut self,
        advancement: &'static Advancement,
        criterion: &str,
        progress_type: AdvancementProgressType,
    ) {
        let Some(player) = self.player.upgrade() else {
            return;
        };
        if !crate::plugin::player_events::listens_to_advancement_progress(&player) {
            return;
        }
        let progress = self.progress.get_mut_or_start_progress(advancement);
        let progress = AdvancementProgressSnapshot {
            done: progress.is_done(),
            completed_criteria: progress
                .get_completed_criteria()
                .map(|name| name.to_string())
                .collect(),
            remaining_criteria: progress
                .get_remaining_criteria()
                .map(|name| name.to_string())
                .collect(),
        };
        self.pending_progress.push(ProgressNotice {
            advancement,
            criterion: criterion.to_owned(),
            progress_type,
            progress,
        });
        player
            .advancement_progress_pending
            .store(true, Ordering::Release);
    }

    /// Fires `AdvancementEventAdvancementProgressEvent` for the criterion changes that
    /// [`Self::award`] and [`Self::revoke`] noted. Call it after releasing the player's
    /// advancement lock, as [`Self::finish_award`] does.
    pub fn finish_progress(player: &Arc<Player>) {
        // `note_progress` records only while a handler listens and raises the flag, so with no
        // flag there is nothing to take and no lock to wait for.
        if !player
            .advancement_progress_pending
            .swap(false, Ordering::Acquire)
        {
            return;
        }
        let pending = std::mem::take(
            &mut player
                .advancements
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .pending_progress,
        );
        // A handler that left since `note_progress` takes the notes of this call with it.
        if !crate::plugin::player_events::listens_to_advancement_progress(player) {
            return;
        }
        for notice in pending {
            crate::plugin::player_events::advancement_progress(
                player,
                notice.advancement.id.to_string(),
                notice.progress,
                notice.criterion,
                notice.progress_type,
            );
        }
    }

    /// Records a criterion award while the player's advancement state is locked.
    ///
    /// Call [`Self::finish_award`] after releasing the lock so completion events and rewards can
    /// safely re-enter advancement APIs.
    pub fn award(
        &mut self,
        advancement: &'static Advancement,
        criterion: &str,
    ) -> AdvancementAward {
        let mut result = AdvancementAward::default();
        if !self.manager.enabled {
            return result;
        }
        let (granted, now_done) = {
            let progress = self.progress.get_mut_or_start_progress(advancement);
            let was_done = progress.is_done();
            let granted = progress.grant_progress(criterion);
            let now_done = !was_done && progress.is_done();
            (granted, now_done)
        };

        if granted {
            self.note_progress(advancement, criterion, AdvancementProgressType::Grant);
            self.unregister_criterion_listener(advancement, criterion);
            result.awarded = true;
            self.progress_changed.insert(advancement);
            if now_done {
                result.completed = true;
                self.unregister_listeners(advancement);
            }
        }
        if now_done {
            self.mark_for_visibility_update(advancement);
        }
        result
    }

    /// Runs the callback-producing side effects of a completed award.
    ///
    /// This must only be called after releasing the player's advancement lock.
    pub fn finish_award(
        player: &Arc<Player>,
        advancement: &'static Advancement,
        result: AdvancementAward,
    ) {
        Self::finish_progress(player);
        if !result.completed {
            return;
        }

        if let Some(server) = player.world().server.upgrade() {
            let event =
                crate::plugin::api::events::player::player_advancement_done::PlayerAdvancementDoneEvent::new(
                    player.clone(),
                    advancement.id.to_string(),
                );
            server.plugin_manager.fire_blocking(&server, event);
        }
        Self::grant_reward(player, advancement.reward);
        if let Some(display) = advancement.display
            && display.announce_to_chat
            && player
                .world()
                .level_info
                .load()
                .game_rules
                .show_advancement_messages
        {
            let player_name = player.get_display_name();
            let je_component = TextComponent::translate(
                display.frame_type.get_translation(),
                [player_name.clone(), advancement.name()],
            );
            let je_packet = CSystemChatMessage::new(&je_component, false);

            let be_packet = SText::translation(
                translation::bedrock::CHAT_TYPE_ACHIEVEMENT.to_string(),
                vec![
                    player_name.0.to_bedrock_string(),
                    format!("{}§r", advancement.name().0.to_bedrock_legacy(Locale::EnUs)),
                ],
            );

            player.world().broadcast_editioned(&je_packet, &be_packet);
        }
    }

    /// Revokes a previously awarded advancement, clearing its progress state.
    pub fn revoke(&mut self, advancement: &'static Advancement, criterion: &str) -> bool {
        let mut result = false;
        let (revoked, became_incomplete) = {
            let progress = self.progress.get_mut_or_start_progress(advancement);
            let was_done = progress.is_done();
            let revoked = progress.revoke_progress(criterion);
            let became_incomplete = was_done && !progress.is_done();
            (revoked, became_incomplete)
        };

        if revoked {
            self.note_progress(advancement, criterion, AdvancementProgressType::Revoke);
            self.register_listeners(advancement);
            self.progress_changed.insert(advancement);
            result = true;
        }

        if became_incomplete {
            self.mark_for_visibility_update(advancement);
        }
        result
    }

    /// set the selected advancement tab of the player
    pub fn set_selected_tab(&mut self, advancement: Option<&'static Advancement>) {
        let old = self.last_selected_tab;
        if let Some(value) = advancement
            && value.is_root()
            && value.display.is_some()
        {
            self.last_selected_tab = advancement;
        } else {
            self.last_selected_tab = None;
        }
        if old != self.last_selected_tab
            && let Some(player) = self.player.upgrade()
        {
            let tab_id = self.last_selected_tab.map(|adv| adv.id.clone());
            player.try_send_client_packet(&CSelectAdvancementsTab::new(tab_id));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::advancement_data::AdvancementManager;
    use pumpkin_data::Advancement;
    use tempfile::tempdir;

    #[test]
    fn advancement_progress() {
        let mut criteria = HashMap::new();
        criteria.insert(Arc::from("testCriteria"), CriterionProgress::default());
        criteria.insert(Arc::from("testCriteria2"), CriterionProgress::default());
        let requirements = AdvancementRequirement {
            requirements: vec![
                vec![Arc::from("testCriteria")],
                vec![Arc::from("testCriteria2")],
            ],
        };
        let mut progress = AdvancementProgress {
            criteria,
            requirements,
        };
        assert!(!progress.is_done());
        assert!(!progress.has_progress());
        progress.grant_progress("testCriteria");
        assert!(!progress.is_done());
        assert!(progress.has_progress());
        progress.grant_progress("testCriteria2");
        assert!(progress.is_done());
        assert!(progress.has_progress());
    }

    #[test]
    fn new_player_advancement() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true));
        let id = Uuid::new_v4();
        let pa = PlayerAdvancement::new(manager, id);
        assert!(pa.is_save_enabled());
        assert!(pa.is_first_packet);
        assert!(pa.roots_to_update.is_empty());
        assert!(pa.progress.is_empty());
    }

    #[test]
    fn get_or_start_progress() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true));
        let id = Uuid::new_v4();
        let mut pa = PlayerAdvancement::new(manager, id);
        let adv = Advancement::STORY_ROOT;
        let progress = pa.progress.get_mut_or_start_progress(adv);
        assert!(
            !progress.is_done(),
            "New progress should not be marked done by default"
        );
    }

    #[tokio::test]
    async fn disabled_advancements_preserve_saved_progress_and_reject_awards() {
        let temp_dir = tempdir().unwrap();
        let id = Uuid::new_v4();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true));
        let mut enabled = PlayerAdvancement::new(manager, id);
        let advancement = Advancement::STORY_ROOT;
        assert!(enabled.award(advancement, "crafting_table").completed);
        enabled.save().await.unwrap();
        let saved = std::fs::read(&enabled.path).unwrap();

        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), false, true));
        let mut disabled = PlayerAdvancement::new(manager, id);
        disabled.load().unwrap();
        disabled.register_listeners(advancement);
        assert!(disabled.active_listeners.is_empty());
        assert!(disabled.progress.is_empty());
        assert!(!disabled.award(advancement, "crafting_table").awarded);
        assert!(disabled.progress.is_empty());
        disabled.save().await.unwrap();
        assert_eq!(std::fs::read(&disabled.path).unwrap(), saved);
    }

    #[test]
    fn revoke_advancement() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true));
        let id = Uuid::new_v4();
        let mut pa = PlayerAdvancement::new(manager, id);
        let adv = Advancement::STORY_ROOT;
        {
            let progress_mut = pa.progress.get_mut_or_start_progress(adv);
            progress_mut.grant_progress("crafting_table");
        };
        assert!(pa.progress.get_mut_or_start_progress(adv).is_done());
        pa.revoke(adv, "crafting_table");
        assert!(!pa.progress.get_mut_or_start_progress(adv).is_done());
    }

    #[tokio::test]
    async fn save_advancement_progress() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true));
        let id = Uuid::new_v4();
        let mut pa = PlayerAdvancement::new(manager, id);

        // Add some advancement progress
        let adv = Advancement::STORY_ROOT;
        {
            let progress_mut = pa.progress.get_mut_or_start_progress(adv);
            progress_mut.grant_progress("crafting_table");
        };

        // Save should succeed
        assert!(pa.save().await.is_ok(), "Save should succeed");

        // File should exist
        assert!(pa.path.exists(), "Saved file should exist");

        let file: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&pa.path).unwrap()).unwrap();
        assert_eq!(
            file["DataVersion"],
            pumpkin_data::game_version::WORLD_VERSION
        );
        let progress = &file["minecraft:story/root"];
        assert_eq!(progress["done"], true);
        assert!(progress["criteria"]["crafting_table"].is_string());
    }

    #[tokio::test]
    async fn failed_load_preserves_advancement_file() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true));
        let mut pa = PlayerAdvancement::new(manager, Uuid::new_v4());
        let unreadable = format!(
            r#"{{
  "minecraft:adventure/adventuring_time": {{
    "criteria": {{"minecraft:taiga": "not a timestamp"}},
    "done": false
  }},
  "DataVersion": {}
}}"#,
            pumpkin_data::game_version::WORLD_VERSION
        );
        std::fs::write(&pa.path, &unreadable).unwrap();

        assert!(matches!(pa.load(), Err(AdvancementDataError::Json(_))));
        assert!(pa.award(Advancement::STORY_ROOT, "crafting_table").awarded);
        pa.save().await.unwrap();

        assert_eq!(std::fs::read(&pa.path).unwrap(), unreadable.as_bytes());
        let kept: Vec<_> = std::fs::read_dir(pa.path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|kept| *kept != pa.path)
            .collect();
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert!(kept[0].to_string_lossy().contains("_corrupted_"));
        assert_eq!(std::fs::read(&kept[0]).unwrap(), unreadable.as_bytes());

        std::fs::write(&pa.path, b"{}").unwrap();
        pa.reload().unwrap();
        assert!(pa.award(Advancement::STORY_ROOT, "crafting_table").awarded);
        pa.save().await.unwrap();

        pa.reload().unwrap();
        assert!(
            pa.progress
                .map
                .get(Advancement::STORY_ROOT)
                .is_some_and(AdvancementProgress::is_done)
        );
    }

    #[tokio::test]
    async fn vanilla_advancements_round_trip_with_unloaded_progress() {
        let dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(dir.path(), true, true));
        let mut pa = PlayerAdvancement::new(manager, Uuid::new_v4());
        std::fs::write(
            &pa.path,
            format!(
                r#"{{
          "minecraft:adventure/adventuring_time": {{
            "criteria": {{"minecraft:taiga": "2026-12-16 02:05:20 +0100", "pack:extra": "2026-12-16 01:05:20 +0000"}},
            "done": true
          }},
          "pack:custom": {{"criteria": {{"criterion": "2026-12-16 03:05:20 +0200"}}, "done": true}},
          "DataVersion": {}
        }}"#,
                pumpkin_data::game_version::WORLD_VERSION
            ),
        )
        .unwrap();

        let adv = Advancement::ADVENTURE_ADVENTURING_TIME;
        pa.load().unwrap();
        let progress = &pa.progress.map[adv];
        assert!(progress.is_criterion_done("minecraft:taiga"));
        assert!(!progress.is_done());
        pa.revoke(adv, "minecraft:taiga");
        assert!(
            pa.award(Advancement::STORY_ROOT, "crafting_table")
                .awarded()
        );
        pa.save().await.unwrap();

        let json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&pa.path).unwrap()).unwrap();
        let partial = &json["minecraft:adventure/adventuring_time"];
        assert_eq!(
            partial["criteria"],
            serde_json::json!({"pack:extra": "2026-12-16 01:05:20 +0000"})
        );
        assert_eq!(partial["done"], false);
        assert_eq!(
            json["pack:custom"]["criteria"]["criterion"],
            "2026-12-16 01:05:20 +0000"
        );
        assert_eq!(json["pack:custom"]["done"], true);
        pa.reload().unwrap();
        assert!(pa.progress.map[Advancement::STORY_ROOT].is_done());
        assert!(!pa.progress.map[adv].is_criterion_done("minecraft:taiga"));
    }

    /// Vanilla `PlayerAdvancements` reads the file through `DataFixTypes.ADVANCEMENTS`.
    #[tokio::test]
    async fn an_advancement_file_of_an_older_version_is_upgraded() {
        let dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(dir.path(), true, true));
        let mut pa = PlayerAdvancement::new(manager, Uuid::new_v4());
        let date = "2021-12-16 01:05:20 +0000";
        // 2730 is Minecraft 1.17.1.
        let file = serde_json::json!({
            "DataVersion": 2730,
            "minecraft:story/root": {"criteria": {"crafting_table": date}, "done": true},
            "minecraft:nether/use_lodestone": {"criteria": {"use_lodestone": date}, "done": true},
            "minecraft:husbandry/complete_catalogue": {
                "criteria": {"textures/entity/cat/british_shorthair.png": date},
                "done": false
            },
        });
        std::fs::write(&pa.path, file.to_string()).unwrap();

        pa.load().unwrap();

        assert!(pa.progress.map[Advancement::STORY_ROOT].is_done());
        assert!(pa.progress.map[Advancement::ADVENTURE_USE_LODESTONE].is_done());
        assert!(
            pa.progress.map[Advancement::HUSBANDRY_COMPLETE_CATALOGUE]
                .is_criterion_done("minecraft:british_shorthair")
        );
        pa.save().await.unwrap();
        let json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&pa.path).unwrap()).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "DataVersion": pumpkin_data::game_version::WORLD_VERSION,
                "minecraft:story/root": {"criteria": {"crafting_table": date}, "done": true},
                "minecraft:adventure/use_lodestone": {
                    "criteria": {"use_lodestone": date},
                    "done": true
                },
                "minecraft:husbandry/complete_catalogue": {
                    "criteria": {"minecraft:british_shorthair": date},
                    "done": false
                },
            })
        );
    }

    #[tokio::test]
    async fn an_advancement_file_of_a_newer_version_is_not_changed() {
        let dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(dir.path(), true, true));
        let mut pa = PlayerAdvancement::new(manager, Uuid::new_v4());
        let version = pumpkin_data::game_version::WORLD_VERSION + 1;
        let newer = format!(r#"{{"DataVersion": {version}}}"#);
        std::fs::write(&pa.path, &newer).unwrap();

        assert!(matches!(pa.load(), Err(AdvancementDataError::Version(v)) if v == version));
        assert!(pa.award(Advancement::STORY_ROOT, "crafting_table").awarded);
        pa.save().await.unwrap();

        assert_eq!(std::fs::read(&pa.path).unwrap(), newer.as_bytes());
    }

    #[tokio::test]
    async fn legacy_advancement_file_is_migrated_to_vanilla_format() {
        let dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(dir.path(), true, true));
        let mut pa = PlayerAdvancement::new(manager, Uuid::new_v4());
        std::fs::write(&pa.path, br#"{
          "minecraft:story/root": {"crafting_table": {"secs_since_epoch": 4, "nanos_since_epoch": 500000000}}
        }"#).unwrap();
        pa.load().unwrap();
        assert!(pa.progress.map[Advancement::STORY_ROOT].is_done());
        pa.save().await.unwrap();

        let json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&pa.path).unwrap()).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "DataVersion": pumpkin_data::game_version::WORLD_VERSION,
                "minecraft:story/root": {
                    "criteria": {"crafting_table": "1970-01-01 00:00:04 +0000"},
                    "done": true
                }
            })
        );
    }

    #[tokio::test]
    async fn save_disabled() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, false));
        let id = Uuid::new_v4();
        let mut pa = PlayerAdvancement::new(manager, id);

        // Add some advancement progress
        let adv = Advancement::STORY_ROOT;
        {
            let progress_mut = pa.progress.get_mut_or_start_progress(adv);
            progress_mut.grant_progress("crafting_table");
        };

        // Save should return Ok but not actually save
        assert!(
            pa.save().await.is_ok(),
            "Save with disabled saving should return Ok"
        );
        assert!(
            !pa.path.exists(),
            "File should not be created when saving is disabled"
        );
    }

    #[tokio::test]
    async fn load_nonexistent_file() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true));
        let id = Uuid::new_v4();
        let mut pa = PlayerAdvancement::new(manager, id);

        // Load from nonexistent file should return Ok (not error)
        assert!(
            pa.load().is_ok(),
            "Loading from nonexistent file should return Ok"
        );
        assert!(pa.progress.is_empty(), "Advancements should remain empty");
    }

    #[tokio::test]
    async fn load_advancement_progress() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true));

        let id = Uuid::new_v4();
        let mut pa = PlayerAdvancement::new(manager, id);
        // Create a JSON file with advancement data
        let adv = Advancement::STORY_ROOT;
        let mut progress = AdvancementProgress::default();
        progress.update(AdvancementRequirement::from_const(adv.requirements));
        progress.grant_progress("crafting_table");
        let data = serde_json::json!({ adv.id.to_string():progress });
        std::fs::write(&pa.path, data.to_string()).unwrap();

        // Load the file
        assert!(pa.load().is_ok(), "Load should succeed");

        // Verify the advancement was loaded
        let loaded_progress = pa.progress.get_mut_or_start_progress(adv);
        assert!(
            loaded_progress.is_done(),
            "Loaded advancement should be marked complete"
        );
    }

    #[tokio::test]
    async fn save_load_roundtrip() {
        let temp_dir = tempdir().unwrap();

        // Create and save advancements
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true));
        let id = Uuid::new_v4();
        let mut pa = PlayerAdvancement::new(manager.clone(), id);

        let adv = Advancement::STORY_ROOT;
        {
            let progress_mut = pa.progress.get_mut_or_start_progress(adv);
            progress_mut.grant_progress("crafting_table");
        };

        assert!(pa.save().await.is_ok(), "Save should succeed");

        // Load the saved advancements into a new instance
        let mut pa_loaded = PlayerAdvancement::new(manager, id);
        assert!(pa_loaded.load().is_ok(), "Load should succeed");

        // Verify the loaded data matches the saved data
        let loaded_progress = pa_loaded.progress.get_mut_or_start_progress(adv);
        assert!(
            loaded_progress.is_done(),
            "Loaded progress should match saved progress"
        );
        assert_eq!(
            pa_loaded.progress.len(),
            pa.progress.len(),
            "Loaded advancements count should match"
        );
    }

    #[tokio::test]
    async fn load_invalid_advancement_id() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true));

        // Create a JSON file with invalid advancement ID
        let mut criteria = HashMap::new();
        criteria.insert(Arc::from("testCriteria"), CriterionProgress::default());
        let requirements = AdvancementRequirement {
            requirements: vec![vec![Arc::from("testCriteria")]],
        };
        let progress = AdvancementProgress {
            criteria,
            requirements,
        };
        let data = serde_json::json!({
            "invalid_advancement_id_12345": progress
        });
        let id = Uuid::new_v4();
        let mut pa = PlayerAdvancement::new(manager, id);
        std::fs::write(&pa.path, data.to_string()).unwrap();

        // Load should still succeed but skip the invalid entry

        assert!(
            pa.load().is_ok(),
            "Load should succeed even with invalid IDs"
        );
        assert!(
            pa.progress.is_empty(),
            "Invalid advancements should be skipped"
        );
    }

    #[tokio::test]
    async fn save_multiple_advancements() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true));
        let id = Uuid::new_v4();
        let mut pa = PlayerAdvancement::new(manager, id);

        // Add multiple advancements
        let adv1 = Advancement::STORY_ROOT;
        let adv2 = Advancement::NETHER_ROOT;

        {
            let progress_mut1 = pa.progress.get_mut_or_start_progress(adv1);
            progress_mut1.grant_progress("crafting_table");
        };
        {
            let progress_mut2 = pa.progress.get_mut_or_start_progress(adv2);
            progress_mut2.grant_progress("entered_nether");
        };

        assert!(pa.save().await.is_ok(), "Save should succeed");

        // Verify both were saved
        let content = std::fs::read_to_string(&pa.path).unwrap();
        let saved_data = disk::decode(content.as_bytes()).unwrap();
        assert_eq!(saved_data.len(), 2, "Should have saved both advancements");
    }

    #[tokio::test]
    async fn ignore_loading() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, false));

        let id = Uuid::new_v4();
        let mut pa = PlayerAdvancement::new(manager, id);
        // Create a JSON file with advancement data
        let adv = Advancement::STORY_ROOT;
        let data = serde_json::json!({ adv.id.to_string(): { "complete": true } });
        std::fs::write(&pa.path, data.to_string()).unwrap();

        //try load the file
        assert!(pa.load().is_ok(), "Load should succeed");

        // Verify that the advancement was not loaded
        assert!(
            pa.progress.is_empty(),
            "The advancement shouldn't have been loaded"
        );
    }

    #[test]
    fn active_listeners_lifecycle() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true));
        let id = Uuid::new_v4();
        let mut pa = PlayerAdvancement::new(manager, id);

        assert!(!pa.active_listeners.is_empty());
        assert!(
            pa.active_listeners
                .contains_key("minecraft:inventory_changed")
        );

        // Awarding unregisters listener
        let _ = pa.award(Advancement::STORY_ROOT, "crafting_table");
        let listeners = pa
            .active_listeners
            .get("minecraft:inventory_changed")
            .unwrap();
        let still_has_crafting_table = listeners
            .iter()
            .any(|l| l.advancement == Advancement::STORY_ROOT && l.criterion == "crafting_table");
        assert!(!still_has_crafting_table);

        // Revoking re-registers listener
        pa.revoke(Advancement::STORY_ROOT, "crafting_table");
        let listeners = pa
            .active_listeners
            .get("minecraft:inventory_changed")
            .unwrap();
        let has_crafting_table_again = listeners
            .iter()
            .any(|l| l.advancement == Advancement::STORY_ROOT && l.criterion == "crafting_table");
        assert!(has_crafting_table_again);
    }

    /// `V1460` types these criteria as `References.BIOME` and `References.ENTITY_NAME`.
    #[test]
    fn biome_and_mob_criteria_of_an_older_version_are_renamed() {
        let dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(dir.path(), true, true));
        let date = "2021-12-16 01:05:20 +0000";
        let mut lost = Vec::new();
        for (version, id, old, advancement, new) in [
            (
                2730,
                "adventure/adventuring_time",
                "minecraft:snowy_tundra",
                Advancement::ADVENTURE_ADVENTURING_TIME,
                "minecraft:snowy_plains",
            ),
            (
                2730,
                "adventure/adventuring_time",
                "minecraft:giant_tree_taiga",
                Advancement::ADVENTURE_ADVENTURING_TIME,
                "minecraft:old_growth_pine_taiga",
            ),
            (
                2230,
                "adventure/kill_all_mobs",
                "minecraft:zombie_pigman",
                Advancement::ADVENTURE_KILL_ALL_MOBS,
                "minecraft:zombified_piglin",
            ),
            (
                2230,
                "adventure/kill_a_mob",
                "minecraft:zombie_pigman",
                Advancement::ADVENTURE_KILL_A_MOB,
                "minecraft:zombified_piglin",
            ),
        ] {
            let mut pa = PlayerAdvancement::new(manager.clone(), Uuid::new_v4());
            let file = serde_json::json!({"DataVersion": version,
                format!("minecraft:{id}"): {"criteria": {old: date}, "done": false}});
            std::fs::write(&pa.path, file.to_string()).unwrap();
            pa.load().unwrap();
            if !pa.progress.map[advancement].is_criterion_done(new) {
                lost.push((id, old, new));
            }
        }
        assert!(lost.is_empty(), "{lost:#?}");
    }

    /// `NamespacedSchema.namespacedString`, `EntityTheRenameningFix` and `CavesAndCliffsRenames`.
    #[test]
    fn criteria_that_become_one_keep_the_earliest_date() {
        let dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(dir.path(), true, true));
        let mut pa = PlayerAdvancement::new(manager, Uuid::new_v4());
        let day = |day: u32| format!("2017-12-{day:02} 00:00:00 +0000");
        let file = serde_json::json!({
            "minecraft:adventure/adventuring_time": {
                "criteria": {"desert_hills": day(3), "mutated_desert": day(2), "desert": day(4)},
                "done": false
            },
            "minecraft:husbandry/bred_all_animals": {
                "criteria": {"bred_cow": day(5)},
                "done": false
            },
            "minecraft:recipes/brewing/speckled_melon": {
                "criteria": {"has_the_recipe": day(6)},
                "done": true
            },
        });
        std::fs::write(&pa.path, file.to_string()).unwrap();

        pa.load().unwrap();

        let file = pa.copy_for_save().unwrap().prepare().unwrap();
        assert_eq!(file.put_in_place().unwrap(), None);
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&pa.path).unwrap()).unwrap();
        assert_eq!(
            saved["minecraft:adventure/adventuring_time"]["criteria"],
            serde_json::json!({"minecraft:desert": day(2)})
        );
        assert_eq!(
            saved["minecraft:husbandry/bred_all_animals"]["criteria"],
            serde_json::json!({"minecraft:cow": day(5)})
        );
        assert_eq!(
            saved["minecraft:recipes/brewing/glistering_melon_slice"]["criteria"]["has_the_recipe"],
            day(6)
        );
    }

    /// `PlayerAdvancements` reads a file without `DataVersion` as version 1343.
    #[test]
    fn a_vanilla_file_without_a_data_version_loads() {
        let dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(dir.path(), true, true));
        let mut pa = PlayerAdvancement::new(manager, Uuid::new_v4());
        std::fs::write(&pa.path, r#"{"minecraft:story/root": {"criteria": {"crafting_table": "2017-12-16 01:05:20 +0000"}, "done": true}}"#).unwrap();
        assert!(
            pa.load().is_ok(),
            "{:?}",
            pa.load().map_err(|e| e.to_string())
        );
    }
}
