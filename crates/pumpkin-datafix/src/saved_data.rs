//! The fixes of vanilla `DataFixTypes.SAVED_DATA_*` for the files that this server reads.
//!
//! Vanilla writes such a file only when its content changes, so a world of the current version can
//! hold a file of a much older one.

use std::path::Path;

use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use serde_json::Value;

/// From this version a text component is JSON (vanilla `ScoreboardDisplayNameFix`).
const JSON_TEXT: i32 = 1514;
/// From this version a text component is a tag (vanilla `UnflattenTextComponentFix`).
const TAG_TEXT: i32 = 4290;
/// From this version `hover_event` and `click_event` have their current shape.
const CURRENT_EVENTS: i32 = 4292;

const DISPLAY_SLOTS: [&str; 19] = [
    "list",
    "sidebar",
    "below_name",
    "sidebar.team.black",
    "sidebar.team.dark_blue",
    "sidebar.team.dark_green",
    "sidebar.team.dark_aqua",
    "sidebar.team.dark_red",
    "sidebar.team.dark_purple",
    "sidebar.team.gold",
    "sidebar.team.gray",
    "sidebar.team.dark_gray",
    "sidebar.team.blue",
    "sidebar.team.green",
    "sidebar.team.aqua",
    "sidebar.team.red",
    "sidebar.team.light_purple",
    "sidebar.team.yellow",
    "sidebar.team.white",
];

fn file_name(file: &Path) -> &str {
    file.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
}

fn is_map(file: &Path) -> bool {
    file.parent()
        .is_some_and(|folder| file_name(folder) == "maps")
        && file_name(file)
            .strip_suffix(".dat")
            .is_some_and(|id| id.parse::<i32>().is_ok())
}

/// The data version from which the format of the file is the current one. The server converts only
/// a part of the older formats, so the caller keeps a copy of a file below it.
#[must_use]
pub fn current_format_since(file: &Path) -> i32 {
    match file_name(file) {
        "scoreboard.dat" => CURRENT_EVENTS,
        "raids.dat" => 4309,
        _ if is_map(file) => TAG_TEXT,
        _ => 0,
    }
}

/// Changes the `data` compound of a saved data file of `from_version` to the current format.
pub fn update_saved_data(file: &Path, data: &mut NbtCompound, from_version: i32) {
    match file_name(file) {
        "scoreboard.dat" => update_scoreboard(data, from_version),
        // Vanilla `RandomSequenceSettingsFix`: the sequences were the whole compound.
        "random_sequences.dat" if from_version < 3565 && !data.has("sequences") => {
            let sequences = std::mem::take(data);
            data.put_compound("sequences", sequences);
        }
        _ => {}
    }
}

fn update_scoreboard(data: &mut NbtCompound, from: i32) {
    for_each_entry(data, "Objectives", |objective| {
        rename_statistic(objective, from);
        update_text(objective, "DisplayName", from);
    });
    for_each_entry(data, "PlayerScores", |score| {
        update_text(score, "display", from);
    });
    for_each_entry(data, "Teams", |team| {
        for key in ["DisplayName", "MemberNamePrefix", "MemberNameSuffix"] {
            update_text(team, key, from);
        }
    });
    // Vanilla `ScoreboardDisplaySlotFix`.
    if from < 3566
        && let Some(NbtTag::Compound(slots)) = data.child_tags.get_mut("DisplaySlots")
    {
        for (number, name) in DISPLAY_SLOTS.iter().enumerate() {
            if let Some(objective) = slots.child_tags.remove(format!("slot_{number}").as_str()) {
                slots.put(name, objective);
            }
        }
    }
}

fn for_each_entry(data: &mut NbtCompound, key: &str, mut fix: impl FnMut(&mut NbtCompound)) {
    if let Some(NbtTag::List(entries)) = data.child_tags.get_mut(key) {
        for entry in entries {
            if let NbtTag::Compound(entry) = entry {
                fix(entry);
            }
        }
    }
}

/// The renames of vanilla `StatsRenameFix` in the criterion of an objective.
fn rename_statistic(objective: &mut NbtCompound, from: i32) {
    let Some(criterion) = objective.get_string("CriteriaName") else {
        return;
    };
    let renamed = match criterion {
        "minecraft.custom:minecraft.swim_one_cm" if from < 1510 => {
            "minecraft.custom:minecraft.walk_on_water_one_cm"
        }
        "minecraft.custom:minecraft.dive_one_cm" if from < 1510 => {
            "minecraft.custom:minecraft.walk_under_water_one_cm"
        }
        "minecraft.custom:minecraft.play_one_minute" if from < 2710 => {
            "minecraft.custom:minecraft.play_time"
        }
        _ => return,
    };
    objective.put_string("CriteriaName", renamed.to_string());
}

fn update_text(entry: &mut NbtCompound, key: &str, from: i32) {
    if !(JSON_TEXT..CURRENT_EVENTS).contains(&from) {
        return;
    }
    let Some(tag) = entry.child_tags.get_mut(key) else {
        return;
    };
    // As vanilla, a string that is no JSON stays a string.
    if from < TAG_TEXT
        && let Some(json) = tag.extract_string()
        && let Ok(value) = serde_json::from_str::<Value>(json)
        && !value.is_null()
    {
        *tag = json_to_nbt(value);
    }
    update_events(tag);
}

fn json_to_nbt(value: Value) -> NbtTag {
    match value {
        // A null has no tag: the callers leave it out.
        Value::Null => NbtTag::String(String::new().into()),
        Value::Bool(value) => NbtTag::Byte(i8::from(value)),
        Value::Number(number) => number.as_i64().map_or_else(
            || NbtTag::Double(number.as_f64().unwrap_or_default()),
            |value| {
                i8::try_from(value).map_or_else(
                    |_| i32::try_from(value).map_or(NbtTag::Long(value), NbtTag::Int),
                    NbtTag::Byte,
                )
            },
        ),
        Value::String(value) => NbtTag::String(value.into()),
        Value::Array(values) => NbtTag::List(
            values
                .into_iter()
                .filter(|value| !value.is_null())
                .map(json_to_nbt)
                .collect(),
        ),
        Value::Object(values) => {
            let mut compound = NbtCompound::new();
            for (key, value) in values {
                if !value.is_null() {
                    compound.put(&key, json_to_nbt(value));
                }
            }
            NbtTag::Compound(compound)
        }
    }
}

/// Vanilla `TextComponentStringifiedFlagsFix` and `TextComponentHoverAndClickEventFix`.
fn update_events(tag: &mut NbtTag) {
    match tag {
        NbtTag::List(values) => values.iter_mut().for_each(update_events),
        NbtTag::Compound(component) => {
            for key in [
                "bold",
                "italic",
                "underlined",
                "strikethrough",
                "obfuscated",
            ] {
                match component.get_string(key) {
                    Some("true") => component.put_bool(key, true),
                    Some("false") => component.put_bool(key, false),
                    _ => {}
                }
            }
            if let Some(NbtTag::Compound(mut event)) = component.child_tags.remove("hoverEvent") {
                update_hover_event(&mut event);
                component.put_compound("hover_event", event);
            }
            if let Some(NbtTag::Compound(mut event)) = component.child_tags.remove("clickEvent") {
                update_click_event(&mut event);
                component.put_compound("click_event", event);
            }
            component.child_tags.values_mut().for_each(update_events);
        }
        _ => {}
    }
}

fn rename(compound: &mut NbtCompound, from: &str, to: &str) {
    if let Some(value) = compound.child_tags.remove(from) {
        compound.put(to, value);
    }
}

fn update_hover_event(event: &mut NbtCompound) {
    match event.get_string("action").unwrap_or_default() {
        "show_text" => rename(event, "contents", "value"),
        "show_item" => match event.child_tags.remove("contents") {
            Some(NbtTag::Compound(contents)) => {
                for (key, value) in contents.child_tags {
                    event.put(&key, value);
                }
            }
            Some(id) => event.put("id", id),
            None => {}
        },
        "show_entity" => {
            if let Some(NbtTag::Compound(mut contents)) = event.child_tags.remove("contents") {
                rename(&mut contents, "id", "uuid");
                rename(&mut contents, "type", "id");
                for (key, value) in contents.child_tags {
                    event.put(&key, value);
                }
            }
        }
        _ => {}
    }
}

fn update_click_event(event: &mut NbtCompound) {
    match event.get_string("action").unwrap_or_default() {
        "open_url" => rename(event, "value", "url"),
        "open_file" => rename(event, "value", "path"),
        "run_command" | "suggest_command" => rename(event, "value", "command"),
        "change_page" => {
            if let Some(page) = event
                .get_string("value")
                .and_then(|page| page.parse::<i32>().ok())
            {
                event.child_tags.remove("value");
                event.put_int("page", page.max(1));
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> NbtTag {
        NbtTag::String(value.to_string().into())
    }

    fn compound(entries: &[(&str, NbtTag)]) -> NbtCompound {
        let mut compound = NbtCompound::new();
        for (key, value) in entries {
            compound.put(key, value.clone());
        }
        compound
    }

    #[test]
    fn a_scoreboard_of_1_20_gets_the_current_format() {
        let json = r#"{"text":"Kills","bold":"true","clickEvent":{"action":"run_command","value":"/a"},"hoverEvent":{"action":"show_text","contents":"h"}}"#;
        let objective = compound(&[
            ("DisplayName", text(json)),
            (
                "CriteriaName",
                text("minecraft.custom:minecraft.play_one_minute"),
            ),
        ]);
        let mut data = compound(&[
            (
                "Objectives",
                NbtTag::List(vec![NbtTag::Compound(objective)]),
            ),
            (
                "DisplaySlots",
                NbtTag::Compound(compound(&[("slot_1", text("kills"))])),
            ),
        ]);
        update_saved_data(Path::new("scoreboard.dat"), &mut data, 2586);

        let click = compound(&[("action", text("run_command")), ("command", text("/a"))]);
        let hover = compound(&[("action", text("show_text")), ("value", text("h"))]);
        let shown = compound(&[
            ("bold", NbtTag::Byte(1)),
            ("text", text("Kills")),
            ("hover_event", NbtTag::Compound(hover)),
            ("click_event", NbtTag::Compound(click)),
        ]);
        let objective = data
            .get_list("Objectives")
            .and_then(|list| list[0].extract_compound())
            .unwrap();
        assert_eq!(objective.get_compound("DisplayName"), Some(&shown));
        assert_eq!(
            objective.get_string("CriteriaName"),
            Some("minecraft.custom:minecraft.play_time")
        );
        assert_eq!(
            data.get_compound("DisplaySlots"),
            Some(&compound(&[("sidebar", text("kills"))]))
        );
    }

    #[test]
    fn a_text_of_the_current_format_stays() {
        let team = compound(&[("DisplayName", text(r#"{"text":"x"}"#))]);
        let mut data = compound(&[("Teams", NbtTag::List(vec![NbtTag::Compound(team)]))]);
        let before = data.clone();
        update_saved_data(Path::new("scoreboard.dat"), &mut data, CURRENT_EVENTS);
        assert_eq!(data, before);
    }

    #[test]
    fn old_random_sequences_move_below_their_key() {
        let mut data = compound(&[("minecraft:a", NbtTag::Int(1))]);
        let old = data.clone();
        update_saved_data(Path::new("random_sequences.dat"), &mut data, 3465);
        assert_eq!(data.get_compound("sequences"), Some(&old));
    }
}
