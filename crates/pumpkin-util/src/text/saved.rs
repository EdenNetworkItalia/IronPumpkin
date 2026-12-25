use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

use super::click::ClickEvent;
use super::hover::HoverEvent;
use super::nbt_de::TagDeserializer;
use super::style::Style;
use crate::identifier::Identifier;

/// The fields of `Style.Serializer.MAP_CODEC`.
const STYLE_FIELDS: [&str; 11] = [
    "color",
    "shadow_color",
    "bold",
    "italic",
    "underlined",
    "strikethrough",
    "obfuscated",
    "click_event",
    "hover_event",
    "insertion",
    "font",
];

/// Tells whether the registries have what a hover event or a `show_dialog` click event shows.
pub(super) type IsKnown<'a> = &'a dyn Fn(&NbtCompound) -> bool;

/// Removes the style fields that a vanilla client does not decode from a saved text component and
/// from the components inside it. Returns whether it removed one.
pub(super) fn remove_bad_style(tag: &mut NbtTag, is_known: IsKnown<'_>) -> bool {
    match tag {
        NbtTag::List(components) => {
            let mut removed = false;
            for component in components {
                removed |= remove_bad_style(component, is_known);
            }
            removed
        }
        NbtTag::Compound(component) => {
            let mut removed = false;
            if let Some(NbtTag::Compound(event)) = component.child_tags.get_mut("hover_event") {
                for name in ["value", "name"] {
                    if let Some(inner) = event.child_tags.get_mut(name) {
                        removed |= remove_bad_style(inner, is_known);
                    }
                }
            }
            for name in STYLE_FIELDS {
                if component
                    .get(name)
                    .is_some_and(|value| !is_valid_style(name, value, is_known))
                {
                    component.child_tags.remove(name);
                    removed = true;
                }
            }
            for name in ["extra", "with", "separator"] {
                if let Some(inner) = component.child_tags.get_mut(name) {
                    removed |= remove_bad_style(inner, is_known);
                }
            }
            removed
        }
        _ => false,
    }
}

fn is_valid_style(name: &str, value: &NbtTag, is_known: IsKnown<'_>) -> bool {
    let mut style = NbtCompound::new();
    style.put(name, value.clone());
    let Ok(style) = Style::deserialize(TagDeserializer(&NbtTag::Compound(style))) else {
        return false;
    };
    style
        .font
        .is_none_or(|font| Identifier::parse(&font).is_ok())
        && style.click_event.is_none_or(|event| match event {
            ClickEvent::ShowDialog { dialog } if dialog.0.is_string() => {
                dialog
                    .0
                    .as_str()
                    .is_some_and(|id| !id.is_empty() && Identifier::parse(id).is_ok())
                    && value.extract_compound().is_some_and(is_known)
            }
            ClickEvent::OpenUrl { url } => is_web_uri(&url),
            // `ClickEvent.Action.OPEN_FILE` is not allowed from a server.
            ClickEvent::OpenFile { .. } => false,
            ClickEvent::ChangePage { page } => i32::try_from(page).is_ok_and(|page| page > 0),
            ClickEvent::Custom { id, .. } => Identifier::parse(&id).is_ok(),
            ClickEvent::ShowDialog { dialog } => match dialog.0.as_ref() {
                Value::Object(dialog) => dialog.contains_key("type"),
                _ => false,
            },
            _ => true,
        })
        && style.hover_event.is_none_or(|event| {
            let decodes = match event {
                HoverEvent::ShowText { value } => !value.is_empty(),
                // `UUID.fromString` takes no form without hyphens.
                HoverEvent::ShowEntity { uuid, .. } => {
                    uuid.len() == 36 && Uuid::parse_str(&uuid).is_ok()
                }
                HoverEvent::ShowItem { .. } => true,
            };
            decodes && value.extract_compound().is_some_and(is_known)
        })
}

/// `Util.parseAndValidateUntrustedUri`: an `http` or `https` URI that `java.net.URI` parses. This
/// refuses the few forms that `java.net.URI` takes without a host.
fn is_web_uri(uri: &str) -> bool {
    let Some((scheme, rest)) = uri.split_once("://") else {
        return false;
    };
    let mut bytes = rest.bytes();
    let mut valid = !rest.starts_with(['/', '?', '#']) && !rest.is_empty();
    while let Some(byte) = bytes.next() {
        valid &= match byte {
            b'%' => {
                bytes.next().is_some_and(|b| b.is_ascii_hexdigit())
                    && bytes.next().is_some_and(|b| b.is_ascii_hexdigit())
            }
            b' ' | b'"' | b'<' | b'>' | b'\\' | b'^' | b'`' | b'{' | b'|' | b'}' => false,
            byte => !byte.is_ascii_control(),
        };
    }
    valid
        && rest.matches('#').count() <= 1
        && ["http", "https"]
            .iter()
            .any(|allowed| scheme.eq_ignore_ascii_case(allowed))
}
