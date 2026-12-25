//! `custom_boss_events.dat`, vanilla `CustomBossEvents` and `CustomBossEvent.Packed`.

use std::collections::BTreeSet;

use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::identifier::Identifier;
use tracing::warn;
use uuid::Uuid;

use super::codec::{component, component_tag, flag, list_of, number, put_nonempty};
use super::overlay::{Entries, MapEntries};
use crate::server::inactive::full_id;
use crate::world::bossbar::custom_bossbar::{CustomBossbar, CustomBossbars};
use crate::world::bossbar::{Bossbar, BossbarColor, BossbarDivisions, BossbarFlags};

const COLORS: [(&str, BossbarColor); 7] = [
    ("pink", BossbarColor::Pink),
    ("blue", BossbarColor::Blue),
    ("red", BossbarColor::Red),
    ("green", BossbarColor::Green),
    ("yellow", BossbarColor::Yellow),
    ("purple", BossbarColor::Purple),
    ("white", BossbarColor::White),
];
const OVERLAYS: [(&str, BossbarDivisions); 5] = [
    ("progress", BossbarDivisions::NoDivision),
    ("notched_6", BossbarDivisions::Notches6),
    ("notched_10", BossbarDivisions::Notches10),
    ("notched_12", BossbarDivisions::Notches12),
    ("notched_20", BossbarDivisions::Notches20),
];
const FLAGS: [(&str, BossbarFlags); 3] = [
    ("DarkenScreen", BossbarFlags::DARKEN_SKY),
    ("PlayBossMusic", BossbarFlags::DRAGON_BAR),
    ("CreateWorldFog", BossbarFlags::CREATE_FOG),
];
const MAX: i32 = 100;

/// What `custom_boss_events.dat` holds beside the live [`CustomBossbars`].
#[derive(Default)]
pub(super) struct BossbarsFile(MapEntries);

fn by_name<T: Copy>(table: &[(&str, T)], tag: Option<&NbtTag>, absent: T) -> Option<T> {
    let Some(tag) = tag else {
        return Some(absent);
    };
    let name = tag.extract_string()?;
    table
        .iter()
        .find_map(|(known, value)| (*known == name).then_some(*value))
}

/// Vanilla `BossBarColor` and `BossBarOverlay` of a value that the table holds.
fn name_of<T: Copy + PartialEq>(table: &[(&'static str, T)], value: T) -> &'static str {
    table
        .iter()
        .find_map(|(name, known)| (*known == value).then_some(*name))
        .unwrap_or_default()
}

fn health(value: i32, max: i32) -> f32 {
    (value as f32 / max as f32).clamp(0.0, 1.0)
}

fn parse(id: &str, entry: &NbtCompound) -> Option<CustomBossbar> {
    let int = |key, absent: i32| {
        entry
            .get(key)
            .map_or(Some(absent), |tag| number(tag).map(|value| value as i32))
    };
    let mut bar = Bossbar::new(component(entry.get("Name")?));
    bar.color = by_name(&COLORS, entry.get("Color"), BossbarColor::White)?;
    bar.division = by_name(
        &OVERLAYS,
        entry.get("Overlay"),
        BossbarDivisions::NoDivision,
    )?;
    for (key, value) in FLAGS {
        bar.flags.set(value, flag(entry, key, false)?);
    }
    let (value, max) = (int("Value", 0)?, int("Max", MAX)?);
    bar.health = health(value, max);
    let players = list_of(entry.get("Players"))?
        .iter()
        .map(|player| match player {
            NbtTag::IntArray(ints) => uuid_from(ints),
            _ => None,
        })
        .collect::<Option<_>>()?;
    let mut bossbar = CustomBossbar::new(id.to_string(), bar);
    bossbar.value = value;
    bossbar.max = max;
    bossbar.visible = flag(entry, "Visible", false)?;
    bossbar.players = players;
    Some(bossbar)
}

fn uuid_from(ints: &[i32]) -> Option<Uuid> {
    let [a, b, c, d] = *<&[i32; 4]>::try_from(ints).ok()?;
    let bits = [a, b, c, d]
        .iter()
        .fold(0u128, |bits, part| (bits << 32) | u128::from(*part as u32));
    Some(Uuid::from_u128(bits))
}

fn tag(bossbar: &CustomBossbar) -> NbtCompound {
    let bar = &bossbar.bossbar_data;
    let mut entry = NbtCompound::new();
    entry.put("Name", component_tag(&bar.title));
    if bossbar.visible {
        entry.put_bool("Visible", true);
    }
    if bossbar.value != 0 {
        entry.put_int("Value", bossbar.value);
    }
    if bossbar.max != MAX {
        entry.put_int("Max", bossbar.max);
    }
    if bar.color != BossbarColor::White {
        entry.put_string("Color", name_of(&COLORS, bar.color).to_string());
    }
    if bar.division != BossbarDivisions::NoDivision {
        entry.put_string("Overlay", name_of(&OVERLAYS, bar.division).to_string());
    }
    for (key, value) in FLAGS {
        if bar.flags.contains(value) {
            entry.put_bool(key, true);
        }
    }
    put_nonempty(
        &mut entry,
        "Players",
        bossbar
            .players
            .iter()
            .map(|player| {
                let bits = player.as_u128();
                let ints = [96, 64, 32, 0].map(|shift| (bits >> shift) as i32);
                NbtTag::IntArray(ints.to_vec())
            })
            .collect(),
    );
    entry
}

impl BossbarsFile {
    /// Puts the boss bars of the file into `bossbars`. No player is there yet.
    pub(super) fn load(file: &NbtCompound, bossbars: &mut CustomBossbars) -> Self {
        let mut entries = Entries::default();
        for (id, saved) in &file.child_tags {
            let full = full_id(id);
            let bossbar = saved
                .extract_compound()
                .filter(|_| Identifier::parse(id).is_ok() && !bossbars.has_bossbar(&full))
                .and_then(|entry| parse(&full, entry).map(|bossbar| (entry, bossbar)));
            if let Some((entry, bossbar)) = bossbar {
                entries.keep_read(full.clone(), entry.clone(), tag(&bossbar));
                bossbars.replace_bossbar(full, bossbar);
            } else {
                warn!("custom_boss_events.dat: the boss bar {id} stays unused, it does not read");
                bossbars.inactive.keep(full_id(id), saved.clone());
                entries.keep_unread(Some(id.to_string()), saved.clone());
            }
        }
        Self(entries)
    }

    /// The `data` compound for the content of `bossbars`, after `removed` went away.
    pub(super) fn content(
        &mut self,
        bossbars: &[CustomBossbar],
        removed: &BTreeSet<String>,
    ) -> NbtCompound {
        self.0.forget(|id| removed.contains(&full_id(id)));
        self.0.merge_map(
            bossbars
                .iter()
                .map(|bossbar| (bossbar.namespace.clone(), tag(bossbar))),
        )
    }
}
