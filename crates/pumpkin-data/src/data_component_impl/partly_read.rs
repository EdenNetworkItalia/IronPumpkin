use std::any::Any;

use pumpkin_nbt::tag::NbtTag;

use crate::data_component::DataComponent;
use crate::data_component_impl::{DataComponentImpl, hash_ops};
use crate::item_stack::{for_save, is_for_client};

/// A component whose saved form did not load in full: the value of the parts that did, and the
/// saved form. The server uses the value and a client gets it. A save writes the saved form back
/// unchanged, so the other parts work again once the server reads them, until the value changes.
pub(crate) struct PartlyRead {
    value: Box<dyn DataComponentImpl>,
    saved: NbtTag,
    /// The hash of what the value that `saved` belongs to would save. It covers the parts that the
    /// component hash leaves out, such as the kept parts of a stack inside the value.
    written: u32,
}

impl PartlyRead {
    pub(crate) fn new(value: Box<dyn DataComponentImpl>, saved: NbtTag) -> Self {
        let written = for_save(|| hash_ops::nbt(&value.write_data()));
        Self {
            value,
            saved,
            written,
        }
    }
}

impl DataComponentImpl for PartlyRead {
    fn write_data(&self) -> NbtTag {
        if is_for_client() {
            return self.value.write_data();
        }
        self.saved_form()
            .map_or_else(|| self.value.write_data(), Clone::clone)
    }
    fn saved_form(&self) -> Option<&NbtTag> {
        let written = for_save(|| hash_ops::nbt(&self.value.write_data()));
        (written == self.written).then_some(&self.saved)
    }
    fn get_hash(&self) -> i32 {
        self.value.get_hash()
    }
    fn equal(&self, other: &dyn DataComponentImpl) -> bool {
        self.value.equal(other)
    }
    #[expect(
        clippy::unreachable,
        reason = "only `get` and `set_data_component` call it, with the type of a value"
    )]
    fn get_enum() -> DataComponent {
        unreachable!("the wrapper has the type of its value")
    }
    fn get_self_enum(&self) -> DataComponent {
        self.value.get_self_enum()
    }
    fn to_dyn(self) -> Box<dyn DataComponentImpl> {
        Box::new(self)
    }
    fn clone_dyn(&self) -> Box<dyn DataComponentImpl> {
        Box::new(Self {
            value: self.value.clone_dyn(),
            saved: self.saved.clone(),
            written: self.written,
        })
    }
    /// The typed value, which `get` and `get_mut` cast to.
    fn as_any(&self) -> &dyn Any {
        self.value.as_any()
    }
    fn as_mut_any(&mut self) -> &mut dyn Any {
        self.value.as_mut_any()
    }
}
