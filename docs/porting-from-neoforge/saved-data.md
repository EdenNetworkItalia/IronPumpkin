# Saved data and crashes

A mod or a plugin that stores items, money or experience must not make a second copy of them after a crash. This page says what one save of IronPumpkin holds, and what the author has to do.

---

## What one save holds

The server takes everything that a save writes at one moment, at the end of a tick: the players with their advancements, the entities, the block entities, the changed chunks, the data of the plugins, the level attachments, the maps, `level.dat` and the other saved data. The autosave, `/save-all`, the unload of a world and the stop use this save. The files are written after the tick, the players first and then the worlds, as in vanilla.

A leave writes the player at once. The server writes these with it, from the same moment:

- the chunks in the reach of the player where the player used a block, an entity, a container or an item since its last write, with their block entities and entities;
- the other online players that used these chunks;
- everything, when a plugin changed the data of a world since its last write.

The server also writes changed chunks with their block entities, without the entities, between two autosaves, as vanilla does. It leaves out the chunks that an online player used: they are written with the player.

What can still go wrong in a crash, as in vanilla:

- The crash comes between two files of one save. A stack that moved between a player and a chest can then be in both or in none.
- A hopper, a dispenser or a minecart moved a stack between two chunks, or between a container and the ground, and the server wrote only one of the two between two autosaves.
- A player left while `/save-off` was active. The server writes the player, and the chunks wait for `/save-on`.

## Key Differences

| Feature | NeoForge | IronPumpkin |
| :--- | :--- | :--- |
| **Data of a level** | `SavedData`, level attachments | Level attachments, or `set-custom-data` of the world for a Wasm plugin. Both are in each full save. |
| **`LevelEvent.Save`** | Fires in each `ServerLevel.save`, after the chunks and the saved data | `WorldSaveEvent` fires before the snapshot of an autosave, of `/save-all` and of the stop. What a handler stores is in this save. |
| **`LevelEvent.Unload`** | Fires in `stopServer`, after the last save | `WorldUnloadEvent` fires before the last snapshot, for an unloaded world and at the stop. What a handler stores is saved. |
| **Unload that fails** | Does not exist | The world goes back into the tick, and `WorldLoadEvent` fires again. |

## Move a stack between a player and a container

The server knows which chunks a player used from the player's own actions: a click in a screen, the use of a block, an item or an entity, a drop, a pickup, and a dispenser that puts armor on the player. It writes these chunks with the player.

It does not know about a move that a plugin or a mod does itself: an item that a command takes out of a distant chest, or a change after a custom packet. The next full save has both sides. A player that leaves before it is written without the chest, and a crash then copies or loses the stack. For such a move, call `save-all` after it, or use a container near the player.

## Store a stack with its owner

Keep a stored stack in the thing that owns it. The server then saves both in one step:

- on the player, for a bank or a backpack of one player;
- in the item, for a backpack that is an item;
- on the block entity or the entity that shows the stack;
- in the data of the world, for a bank that all players share.

Use `to-nbt` and `from-nbt` for the saved form of a stack. Remove the stack from its source before you add it to its target, and do both in one handler or in one task without a wait between them. A save cannot come between two steps of one synchronous handler. It can come between two steps with an `await`.

A level attachment is in each full save. The leave of a player does not look for a change of it. When a player takes a stack out of a level attachment, call `save-all` before you confirm it, or keep the stack in the custom data of the world.

## A file or a database of your own

The server does not know this file, so a crash can separate it from the world. Choose the order that loses a stack and never copies it:

- **The player takes a stack out:** remove the stack from the file, write the file to the disk (`fsync`), then give the stack to the player.
- **The player puts a stack in:** take the stack from the player, call `save-all`, check that it has no error, then write the file.

A crash between the two steps loses the stack. To repair this, write a record with an id before the first step, and close the record after the last step. At the start, show the open records to an administrator. Never pay out an id twice.

Do not use the time of the file, and do not write the file only in the unload of the plugin: a crash does not unload a plugin.

## Backups

`/save-off` stops the autosave and the unload of chunks. `/save-all flush` ends when all files are on the disk, and it reports an error of any part. Copy the folder after it, then run `/save-on`. The file of a player that leaves in the meantime changes, as in vanilla.
