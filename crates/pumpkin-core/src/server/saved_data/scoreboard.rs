//! `scoreboard.dat`, vanilla `ScoreboardSaveData.Packed`.

use pumpkin_data::scoreboard::ScoreboardDisplaySlot;
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_protocol::NumberFormat;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::java::client::play::RenderType;
use pumpkin_util::text::color::NamedColor;
use pumpkin_util::text::{TextComponent, style::Style};
use tracing::warn;

use super::codec::{CURRENT, component, component_tag, flag, list_of, number, put_nonempty};
use super::overlay::{Entries, overlay};
use crate::server::inactive::Inactive;
use crate::world::scoreboard::{
    CollisionRule, DISPLAY_SLOTS, NameTagVisibility, NoTarget, ObjectiveCriterion, Removal,
    Scoreboard, ScoreboardObjective, ScoreboardScore, Team,
};

const OBJECTIVES: &str = "Objectives";
const SCORES: &str = "PlayerScores";
const SLOTS: &str = "DisplaySlots";
const TEAMS: &str = "Teams";

/// What `scoreboard.dat` holds beside the live [`Scoreboard`].
#[derive(Default)]
pub(super) struct ScoreboardFile {
    file: NbtCompound,
    slots: NbtCompound,
    objectives: Entries<String>,
    /// By `(owner, objective)`.
    scores: Entries<(String, String)>,
    teams: Entries<String>,
}

fn parse_render_type(tag: Option<&NbtTag>) -> Option<RenderType> {
    match tag {
        None => Some(RenderType::Integer),
        Some(tag) => match tag.extract_string()? {
            "integer" => Some(RenderType::Integer),
            "hearts" => Some(RenderType::Hearts),
            _ => None,
        },
    }
}

/// The `format` of an entry. `None`: the format is unknown.
fn parse_format(tag: &NbtTag) -> Option<NumberFormat> {
    let format = tag.extract_compound()?;
    let kind = format.get_string("type")?;
    match kind.strip_prefix("minecraft:").unwrap_or(kind) {
        "blank" => Some(NumberFormat::Blank),
        "fixed" => Some(NumberFormat::Fixed(component(format.get("value")?))),
        "styled" => {
            let mut styled = format.clone();
            styled.child_tags.remove("type");
            styled.put_string("text", String::new());
            let style: Style = *component(&NbtTag::Compound(styled)).0.style;
            Some(NumberFormat::Styled(style))
        }
        _ => None,
    }
}

fn format_tag(format: &NumberFormat) -> NbtTag {
    let mut tag = NbtCompound::new();
    let kind = match format {
        NumberFormat::Blank => "minecraft:blank",
        NumberFormat::Fixed(value) => {
            tag.put("value", component_tag(value));
            "minecraft:fixed"
        }
        NumberFormat::Styled(style) => {
            let mut text = TextComponent::text("");
            *text.0.style = style.clone();
            tag = text.to_nbt_compound_for_version(&CURRENT);
            tag.child_tags.remove("text");
            "minecraft:styled"
        }
    };
    tag.put_string("type", kind.to_string());
    NbtTag::Compound(tag)
}

/// What an entry of the objectives holds.
enum Parsed {
    Objective(Box<ScoreboardObjective>),
    UnknownCriterion,
}

fn parse_objective(entry: &NbtCompound) -> Option<Parsed> {
    let criterion = match entry.get("CriteriaName") {
        None => "dummy",
        Some(tag) => tag.extract_string()?,
    };
    let format = match entry.get("format") {
        None => None,
        Some(tag) => Some(parse_format(tag)?),
    };
    let name = entry.get_string("Name")?;
    let display_name = component(entry.get("DisplayName")?);
    let render_type = parse_render_type(entry.get("RenderType"))?;
    let display_auto_update = flag(entry, "display_auto_update", false)?;
    let Some(criterion) = ObjectiveCriterion::parse(criterion) else {
        return Some(Parsed::UnknownCriterion);
    };
    let mut objective =
        ScoreboardObjective::new(name, display_name, render_type, format, criterion);
    objective.display_auto_update = display_auto_update;
    Some(Parsed::Objective(Box::new(objective)))
}

fn objective_tag(objective: &ScoreboardObjective) -> NbtCompound {
    let mut entry = NbtCompound::new();
    entry.put_string("Name", objective.name.clone());
    if objective.criterion != ObjectiveCriterion::Dummy {
        entry.put_string("CriteriaName", objective.criterion.to_string());
    }
    entry.put("DisplayName", component_tag(&objective.display_name));
    if matches!(objective.render_type, RenderType::Hearts) {
        entry.put_string("RenderType", "hearts".to_string());
    }
    if objective.display_auto_update {
        entry.put_bool("display_auto_update", true);
    }
    if let Some(format) = &objective.number_format {
        entry.put("format", format_tag(format));
    }
    entry
}

fn parse_score(entry: &NbtCompound) -> Option<ScoreboardScore> {
    let format = match entry.get("format") {
        None => None,
        Some(tag) => Some(parse_format(tag)?),
    };
    let mut score = ScoreboardScore::new(
        entry.get_string("Name")?,
        entry.get_string("Objective")?,
        VarInt(match entry.get("Score") {
            None => 0,
            Some(tag) => number(tag)? as i32,
        }),
        entry.get("display").map(component),
        format,
    );
    score.locked = flag(entry, "Locked", false)?;
    Some(score)
}

fn score_tag(score: &ScoreboardScore) -> NbtCompound {
    let mut entry = NbtCompound::new();
    entry.put_string("Name", score.entity_name.clone());
    entry.put_string("Objective", score.objective_name.clone());
    if score.value.0 != 0 {
        entry.put_int("Score", score.value.0);
    }
    if score.locked {
        entry.put_bool("Locked", true);
    }
    if let Some(display) = &score.display_name {
        entry.put("display", component_tag(display));
    }
    if let Some(format) = &score.number_format {
        entry.put("format", format_tag(format));
    }
    entry
}

fn parse_visibility(tag: Option<&NbtTag>) -> Option<NameTagVisibility> {
    let Some(tag) = tag else {
        return Some(NameTagVisibility::Always);
    };
    let name = tag.extract_string()?;
    [
        NameTagVisibility::Always,
        NameTagVisibility::Never,
        NameTagVisibility::HideForOtherTeams,
        NameTagVisibility::HideForOwnTeam,
    ]
    .into_iter()
    .find(|visibility| visibility.to_str() == name)
}

fn parse_collision(tag: Option<&NbtTag>) -> Option<CollisionRule> {
    let Some(tag) = tag else {
        return Some(CollisionRule::Always);
    };
    let name = tag.extract_string()?;
    [
        CollisionRule::Always,
        CollisionRule::Never,
        CollisionRule::PushOtherTeams,
        CollisionRule::PushOwnTeam,
    ]
    .into_iter()
    .find(|rule| rule.to_str() == name)
}

fn parse_team(entry: &NbtCompound) -> Option<Team> {
    let name = entry.get_string("Name")?.to_string();
    let color = match entry.get("TeamColor") {
        None => None,
        Some(tag) => Some(NamedColor::try_from(tag.extract_string()?).ok()?),
    };
    let mut options = 0;
    if flag(entry, "AllowFriendlyFire", true)? {
        options |= Team::ALLOW_FRIENDLY_FIRE;
    }
    if flag(entry, "SeeFriendlyInvisibles", true)? {
        options |= Team::SEE_FRIENDLY_INVISIBLES;
    }
    let text = |key| entry.get(key).map_or_else(TextComponent::empty, component);
    let players = list_of(entry.get("Players"))?
        .iter()
        .map(|player| player.extract_string().map(str::to_string))
        .collect::<Option<_>>()?;
    Some(Team {
        display_name: entry
            .get("DisplayName")
            .map_or_else(|| TextComponent::text(name.clone()), component),
        options,
        nametag_visibility: parse_visibility(entry.get("NameTagVisibility"))?,
        death_message_visibility: parse_visibility(entry.get("DeathMessageVisibility"))?,
        collision_rule: parse_collision(entry.get("CollisionRule"))?,
        color,
        player_prefix: text("MemberNamePrefix"),
        player_suffix: text("MemberNameSuffix"),
        players,
        name,
    })
}

fn team_tag(team: &Team) -> NbtCompound {
    let mut entry = NbtCompound::new();
    entry.put_string("Name", team.name.clone());
    entry.put("DisplayName", component_tag(&team.display_name));
    if let Some(color) = team.color {
        entry.put_string("TeamColor", color.name().to_string());
    }
    if !team.is_allow_friendly_fire() {
        entry.put_bool("AllowFriendlyFire", false);
    }
    if !team.can_see_friendly_invisibles() {
        entry.put_bool("SeeFriendlyInvisibles", false);
    }
    for (key, value) in [
        ("MemberNamePrefix", &team.player_prefix),
        ("MemberNameSuffix", &team.player_suffix),
    ] {
        if *value != TextComponent::empty() {
            entry.put(key, component_tag(value));
        }
    }
    for (key, visibility) in [
        ("NameTagVisibility", team.nametag_visibility),
        ("DeathMessageVisibility", team.death_message_visibility),
    ] {
        if visibility != NameTagVisibility::Always {
            entry.put_string(key, visibility.to_str().to_string());
        }
    }
    if team.collision_rule != CollisionRule::Always {
        entry.put_string("CollisionRule", team.collision_rule.to_str().to_string());
    }
    put_nonempty(
        &mut entry,
        "Players",
        team.players
            .iter()
            .map(|player| NbtTag::String(player.clone().into()))
            .collect(),
    );
    entry
}

fn slots_tag(scoreboard: &Scoreboard) -> NbtCompound {
    let mut slots = NbtCompound::new();
    for (name, slot) in DISPLAY_SLOTS {
        if let Some(objective) = scoreboard.get_display_objective(*slot) {
            slots.put_string(name, objective.to_string());
        }
    }
    slots
}

fn slot_by_name(name: &str) -> Option<ScoreboardDisplaySlot> {
    DISPLAY_SLOTS
        .iter()
        .find_map(|(slot_name, slot)| (*slot_name == name).then_some(*slot))
}

impl ScoreboardFile {
    pub(super) fn new(file: NbtCompound) -> Self {
        Self {
            file,
            ..Self::default()
        }
    }

    /// Puts the content of the file into `scoreboard`, in the order of vanilla
    /// `ServerScoreboard.load`: objectives, scores, display slots, teams. It sends no packet:
    /// no player is there yet.
    pub(super) fn load(&mut self, scoreboard: &mut Scoreboard) {
        self.load_objectives(scoreboard);
        self.load_scores(scoreboard);
        self.load_slots(scoreboard);
        self.load_teams(scoreboard);
        scoreboard.track_removals();
    }

    fn entries(&self, key: &str) -> Vec<NbtTag> {
        list_of(self.file.get(key)).unwrap_or_default().to_vec()
    }

    fn load_objectives(&mut self, scoreboard: &mut Scoreboard) {
        let mut inactive = Inactive::default();
        for tag in self.entries(OBJECTIVES) {
            let entry = tag.extract_compound();
            match entry.and_then(parse_objective) {
                Some(Parsed::Objective(objective))
                    if scoreboard.get_objective(&objective.name).is_none() =>
                {
                    let name = objective.name.clone();
                    if let Some(entry) = entry {
                        self.objectives
                            .keep_read(name, entry.clone(), objective_tag(&objective));
                    }
                    scoreboard.add_objective(&NoTarget, *objective);
                }
                parsed => {
                    let name = entry
                        .and_then(|entry| entry.get_string("Name"))
                        .map(str::to_string);
                    let why = if matches!(parsed, Some(Parsed::UnknownCriterion)) {
                        "its criterion is unknown"
                    } else {
                        "it does not read"
                    };
                    warn!(
                        "scoreboard.dat: the objective {} stays unused, {why}",
                        name.as_deref().unwrap_or("without a name")
                    );
                    if let Some(name) = &name {
                        inactive.keep(name.clone(), tag.clone());
                    }
                    self.objectives.keep_unread(name, tag);
                }
            }
        }
        scoreboard.inactive_objectives = inactive;
    }

    /// After the objectives: a score of an absent one stays in the file.
    fn load_scores(&mut self, scoreboard: &mut Scoreboard) {
        for tag in self.entries(SCORES) {
            let entry = tag.extract_compound();
            let key = entry.and_then(|entry| {
                Some((
                    entry.get_string("Name")?.to_string(),
                    entry.get_string("Objective")?.to_string(),
                ))
            });
            match entry.and_then(parse_score) {
                Some(score)
                    if scoreboard.get_objective(&score.objective_name).is_some()
                        && scoreboard
                            .get_score(&score.entity_name, &score.objective_name)
                            .is_none() =>
                {
                    if let (Some(key), Some(entry)) = (key, entry) {
                        self.scores.keep_read(key, entry.clone(), score_tag(&score));
                    }
                    scoreboard.update_score(&NoTarget, score);
                }
                _ => {
                    warn!("scoreboard.dat: a score of {key:?} stays unused");
                    // A new objective of the name would take the scores of an absent one.
                    if let Some((_, objective)) = &key
                        && scoreboard.get_objective(objective).is_none()
                    {
                        scoreboard
                            .inactive_objectives
                            .keep(objective.clone(), tag.clone());
                    }
                    self.scores.keep_unread(key, tag);
                }
            }
        }
    }

    fn load_slots(&mut self, scoreboard: &mut Scoreboard) {
        if let Some(slots) = self.file.get_compound(SLOTS) {
            for (name, objective) in &slots.child_tags {
                let (Some(slot), Some(shown)) = (slot_by_name(name), objective.extract_string())
                else {
                    continue;
                };
                // The file keeps the slot of an objective that is not there. No list and no
                // plugin sees it before the objective returns.
                if scoreboard.get_objective(shown).is_some() {
                    scoreboard.set_display_objective(&NoTarget, slot, Some(shown));
                } else {
                    scoreboard
                        .inactive_objectives
                        .keep(shown.to_string(), objective.clone());
                }
            }
        }
        self.slots = slots_tag(scoreboard);
    }

    fn load_teams(&mut self, scoreboard: &mut Scoreboard) {
        let mut inactive = Inactive::default();
        for tag in self.entries(TEAMS) {
            let entry = tag.extract_compound();
            match entry.and_then(parse_team) {
                Some(team) if scoreboard.get_team(&team.name).is_none() => {
                    if let Some(entry) = entry {
                        self.teams
                            .keep_read(team.name.clone(), entry.clone(), team_tag(&team));
                    }
                    // Vanilla loads with `addPlayerToTeam`: the last team of a player wins.
                    for player in &team.players {
                        let earlier = scoreboard.get_entity_team(player).map(|t| t.name.clone());
                        if let Some(earlier) = earlier {
                            scoreboard.remove_player_from_team(&NoTarget, &earlier, player);
                        }
                    }
                    scoreboard.add_team(&NoTarget, team);
                }
                _ => {
                    let name = entry
                        .and_then(|entry| entry.get_string("Name"))
                        .map(str::to_string);
                    warn!(
                        "scoreboard.dat: the team {} stays unused, it does not read",
                        name.as_deref().unwrap_or("without a name")
                    );
                    if let Some(name) = &name {
                        inactive.keep(name.clone(), tag.clone());
                    }
                    self.teams.keep_unread(name, tag);
                }
            }
        }
        scoreboard.inactive_teams = inactive;
    }

    /// Drops what the file holds of an entry that the game removed.
    fn forget(&mut self, removal: &Removal) {
        match removal {
            Removal::Objective(name) => {
                self.objectives.forget(|key| key == name);
                self.scores.forget(|(_, objective)| objective == name);
                let shows = |tag: &NbtTag| tag.extract_string() == Some(name.as_str());
                self.slots.child_tags.retain(|_, tag| !shows(tag));
                if let Some(NbtTag::Compound(slots)) = self.file.child_tags.get_mut(SLOTS) {
                    slots.child_tags.retain(|_, tag| !shows(tag));
                }
            }
            Removal::Score(holder, objective) => {
                self.scores
                    .forget(|key| key.0 == *holder && key.1 == *objective);
            }
            Removal::Team(name) => self.teams.forget(|key| key == name),
        }
    }

    /// The `data` compound for the content of `scoreboard`.
    pub(super) fn content(&mut self, scoreboard: &Scoreboard) -> NbtCompound {
        for removal in scoreboard.removals() {
            self.forget(removal);
        }
        let objectives: Vec<_> = scoreboard
            .get_objectives()
            .values()
            .map(|objective| (objective.name.clone(), objective_tag(objective)))
            .collect();
        let scores = scoreboard
            .get_scores()
            .values()
            .flat_map(|scores| scores.values())
            .map(|score| {
                let key = (score.entity_name.clone(), score.objective_name.clone());
                (key, score_tag(score))
            })
            .collect();
        let teams = scoreboard
            .get_teams()
            .values()
            .map(|team| (team.name.clone(), team_tag(team)))
            .collect();

        let mut data = self.file.clone();
        put_nonempty(&mut data, OBJECTIVES, self.objectives.merge(objectives));
        put_nonempty(&mut data, SCORES, self.scores.merge(scores));
        put_nonempty(&mut data, TEAMS, self.teams.merge(teams));
        let file_slots = self.file.get_compound(SLOTS).cloned().unwrap_or_default();
        let slots = overlay(&file_slots, &self.slots, &slots_tag(scoreboard));
        if slots.is_empty() {
            data.child_tags.remove(SLOTS);
        } else {
            data.put_compound(SLOTS, slots);
        }
        data
    }
}
