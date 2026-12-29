//! The item stack imports of a v0.2 plugin that change or save the data components.

use std::sync::Arc;

use pumpkin_data::{
    AttributeModifierSlot,
    attributes::Attributes,
    data_component::DataComponent,
    data_component_impl::{AttributeModifiersImpl, Modifier, ModifierDisplay, Operation},
    item::Item,
    item_stack::ItemStack,
};
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::text::TextComponent;
use pumpkin_wasm_host::{
    pumpkin::plugin::{
        attributes::Attribute as WitAttribute,
        data_components::DataComponent as WitDataComponent,
        enchantments::Enchantment as WitEnchantment,
        item_stack::{HostItemStack, HostItemStackWithStore, ItemStack as WitItemStack},
    },
    state::PluginHostState,
};
use tokio::sync::Mutex;
use wasmtime::{
    Config, Engine, Store,
    component::{Accessor, HasSelf, Resource},
};

type Host = HasSelf<PluginHostState>;
type Stack = Arc<Mutex<ItemStack>>;

/// Runs `guest` with the accessor that a guest call of an async import gets.
async fn call(
    stack: &Stack,
    guest: impl AsyncFnOnce(
        &Accessor<PluginHostState>,
        &dyn Fn() -> Resource<WitItemStack>,
    ) -> wasmtime::Result<()>,
) -> wasmtime::Result<()> {
    let mut config = Config::new();
    config.wasm_component_model_async(true);
    config.concurrency_support(true);
    let mut store = Store::new(&Engine::new(&config)?, PluginHostState::new());
    let handle: Resource<WitItemStack> = store.data_mut().add(stack.clone())?;
    let handle = || Resource::new_borrow(handle.rep());
    store
        .run_concurrent(async |accessor| guest(accessor, &handle).await)
        .await?
}

fn stack(item: &'static Item) -> Stack {
    Arc::new(Mutex::new(ItemStack::new(1, item)))
}

/// `PatchedDataComponentMap.remove`: a removal for a component that the item has by default,
/// and no entry for another one.
#[tokio::test]
async fn remove_component_records_the_removal_of_a_default_component() -> wasmtime::Result<()> {
    let sword = stack(&Item::IRON_SWORD);
    call(&sword, async |guest, handle| {
        let name = guest.with(|mut host| host.get().add(TextComponent::text("blade")))?;
        Host::set_custom_name(guest, handle(), Some(name)).await?;
        for component in [
            WitDataComponent::Tool,
            WitDataComponent::CustomName,
            WitDataComponent::DyedColor,
        ] {
            Host::remove_component(guest, handle(), component).await?;
        }
        Ok(())
    })
    .await?;
    let sword = sword.lock().await;
    assert_eq!(sword.patch.len(), 1);
    assert!(matches!(sword.patch[0], (DataComponent::Tool, None)));
    assert!(!sword.has_data_component(DataComponent::Tool));
    Ok(())
}

/// The last enchantment leaves no empty entry, so the stack equals a new one. The last
/// attribute modifier leaves an empty list, not the modifiers that the item has by default.
#[tokio::test]
async fn the_removal_of_the_last_entry_leaves_the_patch_clean() -> wasmtime::Result<()> {
    let sword = stack(&Item::IRON_SWORD);
    call(&sword, async |guest, handle| {
        let sharpness = WitEnchantment::Sharpness;
        Host::add_enchantment(guest, handle(), sharpness, 2).await?;
        Host::remove_enchantment(guest, handle(), sharpness).await?;
        Host::add_enchantment(guest, handle(), sharpness, 2).await?;
        Host::remove_custom_enchantment(guest, handle(), "minecraft:sharpness".into()).await
    })
    .await?;
    assert!(sword.lock().await.patch.is_empty());

    call(&sword, async |guest, handle| {
        for attribute in [WitAttribute::AttackDamage, WitAttribute::AttackSpeed] {
            Host::remove_attribute_modifiers(guest, handle(), attribute).await?;
        }
        let left = Host::get_attribute_modifiers(guest, handle()).await?;
        assert!(left.is_empty());
        Ok(())
    })
    .await
}

/// The WIT enum has no attribute of a mod: a plugin gets the other modifiers of the stack.
#[tokio::test]
async fn a_plugin_does_not_get_the_modifier_of_a_mod_attribute() -> wasmtime::Result<()> {
    static MOD_ATTRIBUTE: Attributes = Attributes {
        id: Attributes::COUNT,
        name: "test:mana",
        ..Attributes::LUCK
    };
    let item = stack(&Item::STICK);
    let modifiers = [&MOD_ATTRIBUTE, &Attributes::LUCK].map(|attribute| Modifier {
        r#type: attribute,
        id: attribute.name.into(),
        amount: 1.0,
        operation: Operation::AddValue,
        slot: AttributeModifierSlot::Any,
        display: ModifierDisplay::Default,
    });
    item.lock()
        .await
        .change_data_component(AttributeModifiersImpl {
            attribute_modifiers: modifiers.to_vec().into(),
        });
    call(&item, async |guest, handle| {
        let read = Host::get_attribute_modifiers(guest, handle()).await?;
        let ids: Vec<_> = read.iter().map(|read| read.modifier.id.as_str()).collect();
        assert_eq!(ids, ["minecraft:luck"]);
        Ok(())
    })
    .await
}

/// A plugin that stores a stack as NBT and reads it back, as a vault does, loses nothing of an
/// absent mod.
#[tokio::test]
async fn a_plugin_can_store_a_stack_with_data_that_does_not_load() -> wasmtime::Result<()> {
    // An unknown item reads as a placeholder, which exists after the freeze.
    let _ = pumpkin_data::dynamic::freeze();
    for saved in [
        r#"{id:"minecraft:stone",count:5,components:{"gone:charge":1,"minecraft:damage":-1}}"#,
        r#"{id:"gone:backpack",count:3,components:{"gone:charge":1}}"#,
    ] {
        let saved = pumpkin_nbt::snbt::parse_snbt(saved);
        let saved = saved.as_ref().and_then(NbtTag::extract_compound);
        let stored = saved.and_then(ItemStack::read_item_stack);
        let stored = stored.ok_or_else(|| wasmtime::Error::msg("no stack"))?;
        let mut given = None;
        call(&Arc::new(Mutex::new(stored)), async |guest, handle| {
            given = Host::to_nbt(guest, handle()).await?.ok().flatten();
            Ok(())
        })
        .await?;

        let given = given.ok_or_else(|| wasmtime::Error::msg("no NBT"))?;
        let mut state = PluginHostState::new();
        let read = HostItemStack::from_nbt(&mut state, given)?;
        let read = read.ok_or_else(|| wasmtime::Error::msg("the stack is lost"))?;
        let read = state.get(&read)?.lock().await.to_nbt();
        assert_eq!(read.as_ref(), saved);
    }
    Ok(())
}
