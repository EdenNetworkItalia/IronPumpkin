use std::{fmt::Display, fs, io::ErrorKind, net::IpAddr, path::Path};

use serde::{Deserialize, Serialize, Serializer, de::DeserializeOwned, ser::SerializeSeq};
use serde_json::{Value, value::RawValue};
use time::OffsetDateTime;
use tracing::error;
use uuid::Uuid;

use crate::net::GameProfile;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BannedPlayerEntry {
    pub uuid: Uuid,
    pub name: String,
    #[serde(with = "format::date", default = "OffsetDateTime::now_utc")]
    pub created: time::OffsetDateTime,
    #[serde(default = "unknown_source")]
    pub source: String,
    #[serde(with = "format::option_date", default)]
    pub expires: Option<time::OffsetDateTime>,
    #[serde(default = "default_reason")]
    pub reason: String,
}

impl BannedPlayerEntry {
    #[must_use]
    pub fn new(
        profile: &GameProfile,
        source: String,
        expires: Option<time::OffsetDateTime>,
        reason: String,
    ) -> Self {
        Self {
            uuid: profile.id,
            name: profile.name.clone(),
            created: OffsetDateTime::now_utc(),
            source,
            expires,
            reason,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BannedIpEntry {
    #[serde(deserialize_with = "canonical_ip")]
    pub ip: IpAddr,
    #[serde(with = "format::date", default = "OffsetDateTime::now_utc")]
    pub created: time::OffsetDateTime,
    #[serde(default = "unknown_source")]
    pub source: String,
    #[serde(with = "format::option_date", default)]
    pub expires: Option<time::OffsetDateTime>,
    #[serde(default = "default_reason")]
    pub reason: String,
}

impl BannedIpEntry {
    #[must_use]
    pub fn new(
        ip: IpAddr,
        source: String,
        expires: Option<time::OffsetDateTime>,
        reason: String,
    ) -> Self {
        Self {
            ip: ip.to_canonical(),
            created: OffsetDateTime::now_utc(),
            source,
            expires,
            reason,
        }
    }
}

/// An entry of a ban list file.
pub(super) trait BanEntry: Serialize + DeserializeOwned + Clone + PartialEq {
    /// The field that says who is banned.
    const KEY: &'static str;

    /// The ban of an entry whose key reads, when another part of it does not. The other fields are
    /// read as vanilla `BanListEntry(user, JsonObject)` reads them. `None`: the key does not read.
    fn from_key(entry: &Value, expires: Option<OffsetDateTime>) -> Option<Self>;
}

impl BanEntry for BannedPlayerEntry {
    const KEY: &'static str = "uuid";

    fn from_key(entry: &Value, expires: Option<OffsetDateTime>) -> Option<Self> {
        let field = |name| entry.get(name).and_then(Value::as_str);
        Some(Self {
            uuid: field(Self::KEY)?.parse().ok()?,
            name: field("name").unwrap_or_default().to_string(),
            created: created_or_epoch(field("created")),
            source: field("source").unwrap_or(UNKNOWN_SOURCE).to_string(),
            expires,
            reason: field("reason").unwrap_or(DEFAULT_REASON).to_string(),
        })
    }
}

impl BanEntry for BannedIpEntry {
    const KEY: &'static str = "ip";

    fn from_key(entry: &Value, expires: Option<OffsetDateTime>) -> Option<Self> {
        let field = |name| entry.get(name).and_then(Value::as_str);
        Some(Self {
            ip: field(Self::KEY)?.parse::<IpAddr>().ok()?.to_canonical(),
            created: created_or_epoch(field("created")),
            source: field("source").unwrap_or(UNKNOWN_SOURCE).to_string(),
            expires,
            reason: field("reason").unwrap_or(DEFAULT_REASON).to_string(),
        })
    }
}

const UNKNOWN_SOURCE: &str = "(Unknown)";
const DEFAULT_REASON: &str = "Banned by an operator.";

fn canonical_ip<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<IpAddr, D::Error> {
    IpAddr::deserialize(deserializer).map(|ip| ip.to_canonical())
}

// Vanilla `BanListEntry(user, JsonObject)` reads each of these keys as optional.
fn unknown_source() -> String {
    UNKNOWN_SOURCE.to_string()
}

fn default_reason() -> String {
    DEFAULT_REASON.to_string()
}

/// A fixed date, so that two reads of one entry give equal bans.
fn created_or_epoch(date: Option<&str>) -> OffsetDateTime {
    date.and_then(|date| format::parse(date).ok())
        .unwrap_or(OffsetDateTime::UNIX_EPOCH)
}

/// An entry of a ban list file that does not read. A save writes it back as it is.
pub(super) struct BadEntry<E> {
    raw: Box<RawValue>,
    /// The ban that the list holds for it.
    ban: Option<E>,
}

/// The entries of a ban list file that read, and those that do not.
pub(super) type BanFile<E> = (Vec<E>, Vec<BadEntry<E>>);

fn line_at(content: &[u8], offset: usize) -> usize {
    content[..offset].split(|byte| *byte == b'\n').count()
}

/// A link to nothing, such as to a volume that is not mounted, hides a list.
fn behind_dangling_link(path: &Path) -> bool {
    path.ancestors()
        .any(|part| part.is_symlink() && !part.exists())
}

/// Reads a ban list and writes nothing. `Ok(None)`: there is no file.
///
/// An element of the array that is no ban entry is a bad entry, if its key reads or it has expired:
/// the other bans stay.
///
/// # Errors
/// The file cannot be read, is no JSON array, or holds a ban whose key does not read. The server
/// must not start then, because banned players could join.
pub(super) fn read_ban_list<E: BanEntry>(path: &Path) -> Result<Option<BanFile<E>>, String> {
    let name = path.display();
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == ErrorKind::NotFound && !behind_dangling_link(path) => {
            return Ok(None);
        }
        Err(err) => return Err(format!("Couldn't read the ban list {name}: {err}")),
    };
    let broken =
        |line: usize, cause: &dyn Display| format!("Invalid ban list {name}, line {line}: {cause}");
    let content = std::str::from_utf8(&bytes)
        .map_err(|err| broken(line_at(&bytes, err.valid_up_to()), &err))?;
    // Gson skips a byte order mark.
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let elements: Vec<&RawValue> =
        serde_json::from_str(content).map_err(|err| broken(err.line(), &err))?;

    let mut entries = Vec::with_capacity(elements.len());
    let mut bad = Vec::new();
    for element in elements {
        let text = element.get();
        let err = match serde_json::from_str::<E>(text) {
            Ok(entry) => {
                entries.push(entry);
                continue;
            }
            Err(err) => err,
        };
        // The element borrows from `content`.
        let line = line_at(
            content.as_bytes(),
            text.as_ptr().addr() - content.as_ptr().addr(),
        );
        let value: Option<Value> = serde_json::from_str(text).ok();
        let expires = value
            .as_ref()
            .and_then(|value| value.get("expires")?.as_str())
            .and_then(|date| format::parse(date).ok());
        let expired = expires.is_some_and(|expires| expires < OffsetDateTime::now_utc());
        let ban = value.and_then(|value| E::from_key(&value, expires));
        if ban.is_none() && !expired {
            let key = E::KEY;
            return Err(broken(
                line,
                &format!("the `{key}` of a ban does not read: {err}"),
            ));
        }
        let ban = ban.filter(|_| !expired);
        let effect = if ban.is_some() {
            "Its ban stays active"
        } else {
            "It bans nobody"
        };
        error!("Bad entry in {name}, line {line}: {err}. {effect} and it stays in the file");
        entries.extend(ban.clone());
        bad.push(BadEntry {
            raw: element.to_owned(),
            ban,
        });
    }
    Ok(Some((entries, bad)))
}

/// Writes a ban list. A bad entry keeps its text. When a command removed or changed its ban, the
/// text goes with it.
pub(super) fn serialize_ban_list<E: BanEntry, S: Serializer>(
    entries: &[E],
    bad: &[BadEntry<E>],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let mut unused: Vec<&BadEntry<E>> = bad.iter().collect();
    let mut list = serializer.serialize_seq(None)?;
    for entry in entries {
        match unused
            .iter()
            .position(|bad| bad.ban.as_ref() == Some(entry))
        {
            Some(index) => list.serialize_element(&unused.remove(index).raw)?,
            None => list.serialize_element(entry)?,
        }
    }
    for bad in unused.iter().filter(|bad| bad.ban.is_none()) {
        list.serialize_element(&bad.raw)?;
    }
    list.end()
}

mod format {

    /// Vanilla `BanListEntry.DATE_FORMAT`, `yyyy-MM-dd HH:mm:ss Z`.
    const DATE_FORMAT: &[time::format_description::FormatItem<'static>] = time::macros::format_description!(
        "[year]-[month]-[day] [hour]:[minute]:[second] [offset_hour sign:mandatory][offset_minute]"
    );
    /// Pumpkin writes this form, without the space and with a colon in the offset.
    const COLON_DATE_FORMAT: &[time::format_description::FormatItem<'static>] = time::macros::format_description!(
        "[year]-[month]-[day] [hour]:[minute]:[second][offset_hour sign:mandatory]:[offset_minute]"
    );

    pub fn parse(date: &str) -> Result<time::OffsetDateTime, time::error::Parse> {
        time::OffsetDateTime::parse(date, DATE_FORMAT)
            .or_else(|_| time::OffsetDateTime::parse(date, COLON_DATE_FORMAT))
    }

    pub mod date {
        use serde::{self, Deserialize, Deserializer, Serializer};
        use time::OffsetDateTime;

        use super::DATE_FORMAT;

        pub fn serialize<S: Serializer>(
            date: &OffsetDateTime,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            let s = date
                .format(DATE_FORMAT)
                .map_err(serde::ser::Error::custom)?;
            serializer.serialize_str(&s)
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<OffsetDateTime, D::Error> {
            let s = String::deserialize(deserializer)?;
            super::parse(&s).map_err(serde::de::Error::custom)
        }
    }

    pub mod option_date {
        use serde::{self, Deserialize, Deserializer, Serializer};
        use time::OffsetDateTime;

        use crate::data::banlist_serializer::format::DATE_FORMAT;

        #[expect(clippy::ref_option)]
        pub fn serialize<S: Serializer>(
            date: &Option<OffsetDateTime>,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            if let Some(date) = date {
                let s = date
                    .format(DATE_FORMAT)
                    .map_err(serde::ser::Error::custom)?;
                serializer.serialize_str(&s)
            } else {
                serializer.serialize_str("forever")
            }
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Option<OffsetDateTime>, D::Error> {
            let s = String::deserialize(deserializer)?;
            if s == "forever" {
                Ok(None)
            } else {
                crate::data::banlist_serializer::format::parse(&s)
                    .map(Some)
                    .map_err(serde::de::Error::custom)
            }
        }
    }
}
