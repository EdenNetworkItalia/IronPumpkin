use crate::Block;
use crate::data_component_impl::{DataComponentImpl, hash_ops, int_range, read_bool};
use crate::item_stack::partial::{at_most, entries, field, left_out, text};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::text::TextComponent;

/// `Filterable`: a text, and its form for the players with the chat filter on.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct Filterable<T> {
    pub raw: T,
    pub filtered: Option<T>,
}

/// `Filterable.passThrough`.
impl<T> From<T> for Filterable<T> {
    fn from(raw: T) -> Self {
        Self {
            raw,
            filtered: None,
        }
    }
}

impl<T> Filterable<T> {
    /// Reads `Filterable.codec`: a compound with a `raw` field, or the text alone.
    fn read(tag: &NbtTag, read: impl Fn(&NbtTag) -> Option<T>) -> Option<Self> {
        let Some((compound, raw)) = tag
            .extract_compound()
            .and_then(|compound| Some((compound, compound.get("raw")?)))
        else {
            return read(tag).map(Self::from);
        };
        Some(Self {
            raw: read(raw)?,
            filtered: field(compound, "filtered", read),
        })
    }

    fn write(&self, write: impl Fn(&T) -> NbtTag) -> NbtTag {
        let mut compound = NbtCompound::new();
        compound.put("raw", write(&self.raw));
        if let Some(filtered) = &self.filtered {
            compound.put("filtered", write(filtered));
        }
        NbtTag::Compound(compound)
    }

    fn hash_with(&self, hash: impl Fn(&T) -> u32) -> u32 {
        let mut fields = hash_ops::MapHasher::new();
        fields.put("raw", hash(&self.raw));
        if let Some(filtered) = &self.filtered {
            fields.put("filtered", hash(filtered));
        }
        fields.finish()
    }
}

/// Reads a plain text. Older IronPumpkin saves wrote it as a text component.
fn read_text(tag: &NbtTag) -> Option<String> {
    match tag {
        NbtTag::String(text) => Some(text.to_string()),
        NbtTag::Compound(_) => TextComponent::try_from_nbt(tag).map(TextComponent::get_text),
        _ => None,
    }
}

pub(super) fn read_component(tag: &NbtTag) -> Option<Filterable<TextComponent>> {
    Filterable::read(tag, text)
}

fn write_text(text: &String) -> NbtTag {
    NbtTag::String(text.as_str().into())
}

/// Reads a text and cuts it to `max` UTF-16 units, as `String.length` counts them.
fn read_bounded_text(tag: &NbtTag, max: usize) -> Option<String> {
    let mut text = read_text(tag)?;
    let mut units = 0;
    let end = text.char_indices().find_map(|(index, c)| {
        units += c.len_utf16();
        (units > max).then_some(index)
    });
    if let Some(end) = end {
        left_out(|| format!("cutting a text to {max} characters"));
        text.truncate(end);
    }
    Some(text)
}

fn read_pages<T>(
    book: &NbtCompound,
    max: usize,
    read: impl Fn(&NbtTag) -> Option<Filterable<T>>,
) -> Vec<Filterable<T>> {
    field(book, "pages", |tag| {
        Some(entries(
            at_most(tag.extract_list()?, max, "page"),
            "page",
            read,
        ))
    })
    .unwrap_or_default()
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct WritableBookContentImpl {
    pub pages: Vec<Filterable<String>>,
}
impl WritableBookContentImpl {
    /// `WritableBookContent.MAX_PAGES`, and the bound of `PAGE_CODEC`.
    pub const MAX_PAGES: usize = 100;
    const MAX_PAGE_LENGTH: usize = 1024;

    pub fn read_data(tag: &NbtTag) -> Option<Self> {
        Some(Self {
            pages: read_pages(tag.extract_compound()?, Self::MAX_PAGES, |page| {
                Filterable::read(page, |text| read_bounded_text(text, Self::MAX_PAGE_LENGTH))
            }),
        })
    }
}
impl DataComponentImpl for WritableBookContentImpl {
    fn write_data(&self) -> NbtTag {
        let mut compound = NbtCompound::new();
        let pages = self.pages.iter().map(|page| page.write(write_text));
        compound.put_list("pages", pages.collect());
        NbtTag::Compound(compound)
    }
    fn get_hash(&self) -> i32 {
        let mut fields = hash_ops::MapHasher::new();
        if !self.pages.is_empty() {
            let pages = self.pages.iter();
            fields.put(
                "pages",
                hash_ops::list(pages.map(|page| page.hash_with(|text| hash_ops::string(text)))),
            );
        }
        fields.finish() as i32
    }
    default_impl!(WritableBookContent);
}

/// Vanilla `WrittenBookContent` stores pages as filterable components, so the
/// parsed component is kept instead of being flattened to plain text.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct WrittenBookContentImpl {
    pub title: Filterable<String>,
    pub author: String,
    pub generation: i32,
    pub pages: Vec<Filterable<TextComponent>>,
    pub resolved: bool,
}
impl WrittenBookContentImpl {
    /// `WrittenBookContent.TITLE_MAX_LENGTH`.
    const MAX_TITLE_LENGTH: usize = 32;

    pub fn read_data(tag: &NbtTag) -> Option<Self> {
        let book = tag.extract_compound()?;
        let title = field(book, "title", |title| {
            Filterable::read(title, |text| {
                read_bounded_text(text, Self::MAX_TITLE_LENGTH)
            })
        });
        let author = field(book, "author", |tag| {
            tag.extract_string().map(str::to_string)
        });
        let generation = field(book, "generation", |tag| {
            int_range(tag.as_numeric_int()?, 0, 3)
        });
        Some(Self {
            title: title.unwrap_or_else(|| Filterable::from(String::new())),
            author: author.unwrap_or_default(),
            generation: generation.unwrap_or(0),
            pages: read_pages(book, usize::MAX, read_component),
            resolved: field(book, "resolved", read_bool).unwrap_or(false),
        })
    }
}
impl DataComponentImpl for WrittenBookContentImpl {
    fn write_data(&self) -> NbtTag {
        let mut compound = NbtCompound::new();
        compound.put("title", self.title.write(write_text));
        compound.put_string("author", self.author.clone());
        compound.put_int("generation", self.generation);
        let write = |page: &TextComponent| page.to_nbt_tag_for_version(&hash_ops::TEXT_VERSION);
        let pages = self.pages.iter().map(|page| page.write(write));
        compound.put_list("pages", pages.collect());
        compound.put_bool("resolved", self.resolved);
        NbtTag::Compound(compound)
    }
    fn get_hash(&self) -> i32 {
        let mut fields = hash_ops::MapHasher::new();
        fields
            .put(
                "title",
                self.title.hash_with(|title| hash_ops::string(title)),
            )
            .put("author", hash_ops::string(&self.author));
        if self.generation != 0 {
            fields.put("generation", hash_ops::int(self.generation));
        }
        if !self.pages.is_empty() {
            let pages = self.pages.iter();
            fields.put(
                "pages",
                hash_ops::list(pages.map(|page| page.hash_with(hash_ops::text))),
            );
        }
        if self.resolved {
            fields.put("resolved", hash_ops::boolean(true));
        }
        fields.finish() as i32
    }
    default_impl!(WrittenBookContent);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, Default)]
pub struct DebugStickStateImpl {
    pub properties: Vec<(String, String)>,
}
#[allow(non_upper_case_globals)]
pub const DebugStickStateImpl: DebugStickStateImpl = DebugStickStateImpl {
    properties: Vec::new(),
};
impl DebugStickStateImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let compound = data.extract_compound()?;
        let property = |block: &str| {
            let name = field(compound, block, |tag| {
                let name = tag.extract_string()?;
                Block::from_name(block)?
                    .property_slots
                    .iter()
                    .any(|slot| slot.key.to_str() == name)
                    .then(|| name.to_owned())
            })?;
            Some((block.to_string(), name))
        };
        Some(Self {
            properties: compound
                .child_tags
                .keys()
                .filter_map(|block| property(block))
                .collect(),
        })
    }
}
impl DataComponentImpl for DebugStickStateImpl {
    fn write_data(&self) -> NbtTag {
        let mut compound = NbtCompound::new();
        for (k, v) in &self.properties {
            compound.put_string(k.as_str(), v.clone());
        }
        NbtTag::Compound(compound)
    }
    /// A map from the block id to the name of the selected property.
    fn get_hash(&self) -> i32 {
        hash_ops::map(
            self.properties
                .iter()
                .map(|(block, property)| {
                    (
                        hash_ops::string(&crate::dynamic::namespaced_name(block)),
                        hash_ops::string(property),
                    )
                })
                .collect(),
        ) as i32
    }
    default_impl!(DebugStickState);
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_util::text::color::{Color, NamedColor};

    fn page_texts(pages: &[Filterable<TextComponent>]) -> Vec<String> {
        pages
            .iter()
            .map(|page| page.raw.clone().get_text())
            .collect()
    }

    /// A filterable text of an older IronPumpkin save.
    fn text_tag(value: &str) -> NbtTag {
        let text = TextComponent::text(value.to_string()).0.to_nbt_compound();
        compound(&[("raw", NbtTag::Compound(text))])
    }

    fn compound(values: &[(&str, NbtTag)]) -> NbtTag {
        let mut compound = NbtCompound::new();
        for (key, value) in values {
            compound.put(key, value.clone());
        }
        NbtTag::Compound(compound)
    }

    fn raw_list(values: &[&str]) -> NbtTag {
        NbtTag::List(values.iter().map(|v| text_tag(v)).collect())
    }

    #[test]
    fn written_book_preserves_styled_raw_components() {
        let mut styled = NbtCompound::new();
        styled.put_string("text", "hi".to_string());
        styled.put_string("color", "red".to_string());
        let mut wrapper = NbtCompound::new();
        wrapper.put("raw", NbtTag::Compound(styled));
        let tag = compound(&[
            ("title", text_tag("Styled")),
            ("pages", NbtTag::List(vec![NbtTag::Compound(wrapper)])),
        ]);
        let content = WrittenBookContentImpl::read_data(&tag).unwrap();
        assert_eq!(page_texts(&content.pages), ["hi"]);
        assert_eq!(
            content.pages[0].raw.0.style.color,
            Some(Color::Named(NamedColor::Red))
        );

        let read_back = WrittenBookContentImpl::read_data(&content.write_data()).unwrap();
        assert_eq!(page_texts(&read_back.pages), ["hi"]);
        assert_eq!(
            read_back.pages[0].raw.0.style.color,
            Some(Color::Named(NamedColor::Red))
        );
    }

    #[test]
    fn written_book_reads_raw_pages_and_title() {
        let tag = compound(&[
            ("title", text_tag("A Partner")),
            ("author", NbtTag::String("Dylan Collins".into())),
            ("pages", raw_list(&["first page", "second page"])),
        ]);
        let content = WrittenBookContentImpl::read_data(&tag).unwrap();
        assert_eq!(content.title.raw, "A Partner");
        assert_eq!(content.author, "Dylan Collins");
        assert_eq!(page_texts(&content.pages), ["first page", "second page"]);
    }

    #[test]
    fn written_book_still_reads_plain_strings() {
        let tag = compound(&[
            ("title", NbtTag::String("Plain".into())),
            (
                "pages",
                NbtTag::List(vec![NbtTag::String("plain page".into())]),
            ),
        ]);
        let content = WrittenBookContentImpl::read_data(&tag).unwrap();
        assert_eq!(content.title.raw, "Plain");
        assert_eq!(page_texts(&content.pages), ["plain page"]);
    }

    #[test]
    fn writable_book_reads_raw_pages() {
        let tag = compound(&[("pages", raw_list(&["hello"]))]);
        let content = WritableBookContentImpl::read_data(&tag).unwrap();
        assert_eq!(content.pages, ["hello".to_owned().into()]);
    }

    #[test]
    fn written_book_round_trip_keeps_pages() {
        let content = WrittenBookContentImpl {
            title: "Title".to_string().into(),
            author: "Author".to_string(),
            generation: 1,
            pages: vec![
                TextComponent::text("one").into(),
                TextComponent::text("two").into(),
            ],
            resolved: true,
        };
        let tag = content.write_data();
        let written_compound = match &tag {
            NbtTag::Compound(c) => c,
            _ => panic!("expected a compound"),
        };
        assert!(matches!(
            written_compound.get("title"),
            Some(NbtTag::Compound(_))
        ));
        let read_back = WrittenBookContentImpl::read_data(&tag).unwrap();
        assert_eq!(read_back, content);
    }
}
