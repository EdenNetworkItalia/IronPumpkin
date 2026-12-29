# Porting data attachments from NeoForge

In NeoForge, a mod stores its own data on an entity, a block entity, a chunk or a level with an attachment type. The mod registers the type in `NeoForgeRegistries.ATTACHMENT_TYPES` with `AttachmentType.builder`, and reads and writes the value with `getData`, `setData` and the other methods of `IAttachmentHolder`. A type with a serializer is saved with its holder, a type with copy on death survives the death of a player, and a type with a sync handler reaches the clients.

In IronPumpkin, the `attachments` module of `ironpumpkin-mods` has the same types, holders, saving, copy rules and sync, with Rust types. The handle `AttachmentType<T>` is typed, so a value of another type does not compile. The state that a mixin adds to a vanilla class with `@Unique` also becomes an attachment.

---

## Key Differences

| Feature | NeoForge | IronPumpkin |
| :--- | :--- | :--- |
| **Registration** | `DeferredRegister` of `NeoForgeRegistries.ATTACHMENT_TYPES` | `ModInit::register_attachment_type(name, builder)` in `init`. It returns the `AttachmentType<T>`; keep it in a `OnceLock`. A failed registration stops the server at the freeze of the attachment types, after the last `RegisterEvent`. |
| **Builder** | `AttachmentType.builder(() -> 0)`, `builder(holder -> ..)`, `serializable(..)` | `AttachmentTypeBuilder::new(\|\| 0)`, `with_constructor(\|holder\| ..)`, `serializable(..)` for a value that implements `NbtSerializable` |
| **Builder checks** | `IllegalStateException` for a second serializer, and for `copyOnDeath` or `copyHandler` without a serializer | Compile errors: `serialize` returns a builder that has `copy_on_death` and `copy_handler`, and no second `serialize` |
| **Serializer** | `IAttachmentSerializer` over `ValueInput` and `ValueOutput`, or a `MapCodec` | `AttachmentSerializer` over the NBT compound of the attachment, `NbtSerializer::new(read, write)`, or `serialize_codec` and `serialize_codec_if` for a value whose `pumpkin_codecs` codec encodes a compound |
| **Sync** | `sync(StreamCodec)`, `sync(predicate, StreamCodec)`, `sync(AttachmentSyncHandler)` | `sync_with(encode)`, `sync_to(predicate, encode)`, `sync(handler)`. The encoder writes the bytes that the stream codec of the client reads. |
| **Holders** | `entity`, `player`, `blockEntity`, `chunk`, `level` | `entity` (players through `player.get_entity()`), `attachments::block_entity(&world, &block_entity)`, `attachments::chunk(&world, chunk_pos)`, `world`. Each implements `AttachmentAccess`. |
| **Read** | `getData` returns the stored object | `get_data` returns a clone. Change a value in place with `with_data(ty, \|value\| ..)`, which also marks a block entity or a chunk changed, or store an `Arc` with interior mutability. |
| **Existing value** | `getExistingData`, `getExistingDataOrNull` | `get_existing_data`, an `Option` |

---

## Code Comparison: a mana value on players

### 1. NeoForge implementation (Java)

```java
public static final DeferredRegister<AttachmentType<?>> ATTACHMENT_TYPES =
        DeferredRegister.create(NeoForgeRegistries.Keys.ATTACHMENT_TYPES, ExampleMod.MOD_ID);

public static final Supplier<AttachmentType<Integer>> MANA = ATTACHMENT_TYPES.register("mana",
        () -> AttachmentType.builder(() -> 0)
                .serialize(Codec.INT.fieldOf("mana"))
                .copyOnDeath()
                .sync(ByteBufCodecs.INT)
                .build());

public static void addMana(ServerPlayer player, int amount) {
    player.setData(MANA, player.getData(MANA) + amount);
}
```

### 2. IronPumpkin implementation (Rust)

```rust
use std::sync::OnceLock;

use ironpumpkin_mods::{
    ModInit, NativeMod,
    attachments::{
        AttachmentAccess, AttachmentType, AttachmentTypeBuilder, NbtCompound, NbtSerializer,
    },
    entity::{EntityBase, player::Player},
};

static MANA: OnceLock<AttachmentType<i32>> = OnceLock::new();

# struct ExampleMod;
#
impl NativeMod for ExampleMod {
    // id, display_name and version as usual.
#     fn id(&self) -> &'static str {
#         "examplemod"
#     }
#     fn display_name(&self) -> &'static str {
#         "Example Mod"
#     }
#     fn version(&self) -> &'static str {
#         "1.0.0"
#     }

    fn init(&self, cx: &mut ModInit) {
        // A failed registration stops the server at the freeze of the attachment types.
        if let Ok(mana) = cx.register_attachment_type(
            "examplemod:mana",
            AttachmentTypeBuilder::new(|| 0)
                .serialize(NbtSerializer::new(
                    |nbt: &NbtCompound| nbt.get_int("mana").ok_or_else(|| "no mana".to_owned()),
                    |mana: &i32, nbt: &mut NbtCompound| nbt.put_int("mana", *mana),
                ))
                .copy_on_death()
                // `ByteBufCodecs.INT`: four bytes, big endian.
                .sync_with(|buf, mana: &i32| buf.extend_from_slice(&mana.to_be_bytes())),
        ) {
            let _ = MANA.set(mana);
        }
    }
}

fn add_mana(player: &Player, amount: i32) {
    let Some(&mana) = MANA.get() else {
        return;
    };
    let entity = player.get_entity();
    // `set_data` stores the value and sends it to the NeoForge clients that see the player.
    entity.set_data(mana, entity.get_data(mana) + amount);
}
```

The other holders take the world, because a Pumpkin block entity and a chunk do not know it:

```rust
use std::sync::Arc;

use ironpumpkin_mods::{
    attachments::{self, AttachmentAccess, AttachmentType},
    math::vector2::Vector2,
    pumpkin_core::block::entities::BlockEntity,
    world::World,
};

fn mark_visited(
    world: &World,
    block_entity: &Arc<dyn BlockEntity>,
    chunk_pos: Vector2<i32>,
    visited: AttachmentType<bool>,
) {
    attachments::block_entity(world, block_entity).set_data(visited, true);
    // `None` when the chunk is not loaded.
    if let Some(chunk) = attachments::chunk(world, chunk_pos) {
        chunk.set_data(visited, true);
    }
    world.set_data(visited, true);
}
```

`crates/ironpumpkin-mods/tests/attachments.rs` runs these holders on a server: saving, copy on death and the sync payloads.

---

## Saving

A type with a serializer is saved with its holder under the `neoforge:attachments` key, one compound per type name, as on NeoForge. An entity saves it in its NBT, a player in its player data, a block entity in its NBT inside the chunk, and a chunk at the top level of the chunk NBT. A level saves to `data/neoforge/data_attachments.dat` in its dimension folder, the file of `LevelAttachmentsSavedData`. A type without a serializer does not survive a save. [Saved data and crashes](./saved-data.md) says how to store items. A serializer that returns `false` from `write` saves nothing for the value.

A holder without attachments allocates nothing and writes no key.

## Saved values that the server cannot use

NeoForge logs and drops an entry that it cannot use, so the next save of the holder loses it. IronPumpkin keeps it, on every holder:

- an entry of a type that no mod registers, for example after a mod is removed;
- an entry of a type without a serializer, and an entry with an invalid key;
- an entry that its serializer does not read, or that is not an NBT compound. NeoForge reads such a value as an empty compound;
- the whole `neoforge:attachments` value, when it is not a compound, or when no mod registers any attachment type.

A kept entry is inactive. No mod or plugin reads it, `has_data` is `false` for it, and no client gets it, neither from the attachment sync nor from a block entity update tag. The server writes it back unchanged, and it reads again when its mod returns.

An item can carry the saved data of a holder inside a component: the bees of a hive, `entity_data`, `block_entity_data`, a bucket. A client gets such an item without `ironpumpkin:replaced_attachments` and without the entries of unknown types and of types without a serializer, at any depth. The values of the registered types go with the item, as on NeoForge. A creative client that sends the item back to its slot keeps the whole server item. A copy that a creative client makes in another slot holds only what the client got, as for any part of an item that does not reach a client. An entry of a registered type whose read failed stays in the item view, because the server cannot read it without its holder.

A registered type whose entry did not read can still get a value: `set_data`, `get_data` and `with_data` give it one, and an `EntityConstructing` handler can set one before the load. `remove_data` removes it. In these cases the entry moves, unchanged, to the key `ironpumpkin:replaced_attachments` beside `neoforge:attachments`, a compound of attachment name to saved value. The level file has the same key beside `data`. The server never reads it as an attachment. An entry that is already there stays. It survives a death and a mob conversion. To get a value back, copy it under `neoforge:attachments` while the server is stopped.

A death or a mob conversion drops a kept entry of a type that is registered, has a serializer and has no copy on death, because its value does not survive them either. The server cannot know the rules of an absent type, so the new player or the new mob keeps its entry.

The server logs an unknown type once per name, and a failed read once per name and cause, with the first holder. Without any attachment type, it logs this once.

## Block entities that are built again

Where NeoForge loads data into the block entity that is there, IronPumpkin can build a new one. The attachments follow NeoForge, the kept entries included:

| Path | Attachments of the block entity |
|---|---|
| `/data merge block`, `/setblock` and `/fill` with NBT | kept, and those of the NBT read over them |
| placement of an item with `block_entity_data`, a landing falling block with `TileEntityData` | kept, and those of the data read over them |
| `/clone` | those of the source |
| a structure template or a structure piece | those of the template. A block entity that was there is gone |
| picking a block with its data | the values that read, in the item |

`/data get block` shows the `neoforge:attachments` compound, as on NeoForge, with the kept entries.

A level file that does not read, or that has no `data` compound, is copied to `data_attachments_corrupted_<time>.dat` before the next save writes over it. The server reads the `_old` copy of the last save when there is one. Without any attachment type, the server does not open or write the file.

## Copy on death

Pumpkin keeps the same `Player` when it respawns, where NeoForge creates a new `ServerPlayer` and fires `PlayerEvent.Clone`. IronPumpkin applies the copy rules of that event to the player, and then fires `PlayerEventClone` (`original` is the same player). The copy runs before the handlers of the event, so a handler of any priority sees the player after the copy. NeoForge keeps `getOriginal()` readable for the whole event; here `original` is the new player, so a handler that reads a dropped type through `original` gets the default value. Read it from the snapshot of the event instead: `dropped_data(&event.original_state, ty)` returns the value that the death dropped, or `None` for a type that was copied or had no value. A Wasm plugin has no attachments, so it has no such read. The copy rules:

- After death, only the types with copy on death keep their value.
- When a player leaves the End through the exit portal, every type with a serializer keeps its value, as `PlayerList.respawn(player, true)` does after the credits.
- A type without a serializer never survives a respawn.

A value goes through the copy handler of its type, or else through a write and a read of its serializer. A copy handler that returns `None` or panics drops only that value. The copy runs after the respawn reset, so a handler of `PlayerRespawnPositionEvent` sees every type. The copy handler gets the player with its old attachments taken out, as NeoForge gives it the new player.

A mob that converts, such as a zombie that becomes a drowned, gives its copy-on-death types to the new mob before the new mob spawns, as `LivingConversionEvent.Post` does on NeoForge.

## Sync

A type with a sync handler gets an id in `neoforge:synced_attachment_types`, in registration order. The server sends that registry in the registry sync, so a NeoForge client uses the ids of the server. A change of the value, its creation by `get_data`, a removal and `sync_data` send a `neoforge:sync_attachments` payload to the clients that see the holder and that the sync handler accepts:

- an entity: the players that track it, and the player itself;
- a chunk: the players that got the chunk;
- a block entity: the players that got its chunk, at the start of the next world tick;
- a level: the players of the level.

A client that starts to see a holder gets its synced values: an entity when the client starts to track it, a player on join, respawn and dimension change, a level with the level info, and a chunk with its block entities when the chunk is sent. A vanilla client gets nothing. `sync_data` on a type without a sync handler does nothing, as on NeoForge.

The payloads of one holder leave in the order of their snapshots, so a first sync never overwrites a newer update on the client. No lock of a value is held while a payload is sent, so a `PacketSentEvent` handler can read the holder. A block entity that sleeps in the chunk data with saved attachments wakes when its chunk is sent, so a client gets its synced values after a restart.

## Locks and failures

Each type of a holder has its own lock, and the `send_to_player` of a sync handler and a default constructor run with no lock held. A callback can read and write the other types of the same holder, so `entity.with_data(a, |a| *a += entity.get_data(b))` works. A use of the type of the running `with_data` on the same holder, or of the value that a serializer or a sync handler writes, panics with the name of the type, where a mutex would wait for ever.

A serializer, a copy handler or a sync handler that panics loses only its own value: the holder logs the error and skips the value, as NeoForge catches the exception of one attachment.

## Differences from NeoForge

- The session attachment holder (`getSessionData`) is not supported: no mod of the reference modpack uses it.
- No `RegisterEvent` fires for `neoforge:attachment_types`: register the types in `init`.
- A name in the `minecraft` namespace fails with `AttachmentError::ReservedNamespace`. NeoForge accepts it.
- A use of the type of the running `with_data` on the same holder panics.
- The holder that a default constructor, a serializer or a copy handler gets for a chunk has the chunk data only: a chunk that loads from disk has no world yet.
- Mod code reaches only the attachments of a loaded full chunk. A chunk that Pumpkin turns back into a proto chunk to relight it keeps its attachments.
- The sync of a block entity sends no block update with it, and the payloads of a sent chunk and its block entities are not bundled.
- Every chunk format saves the chunk attachments, also those of a mod that is absent.
- A level that never saved an attachment writes no `data_attachments.dat`.

See the rustdoc of [`ironpumpkin_mods::attachments`](../../crates/ironpumpkin-mods/src/attachments/mod.rs) for every type and method.
