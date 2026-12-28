# Saved data and crashes

A mod or a plugin that stores items, money or experience must not make a second copy of them after a crash. This page says what one save of IronPumpkin holds, and what the author has to do.

---

## What one save holds

The files of the server change only with a full save. The server takes everything that a save writes at one moment, at the end of a tick: the players with their advancements, the entities, the block entities, the changed chunks, the data of the plugins, the level attachments, the maps, `level.dat` and the other saved data. The files are written after the tick, the players first and then the worlds, as in vanilla.

After a crash the disk holds the moment of the last full save. A stack that moved between a player, a container, an entity and the data of a plugin is in one place.

- **A leave writes nothing alone.** The state of the player waits in memory for the next save. A player that joins before this save gets the state from memory.
- **The unload of a chunk writes nothing alone.** Its changes wait in memory, and a load of the chunk takes them from there.
- **A tick that takes long:** a leave and an unload wait for its end. A login of the same player waits too, and is refused with a message when the tick does not end in time. The player keeps all it has.
- **The deletion of a chunk** (`delete-chunk`) waits for the next save too. A load finds the chunk missing at once.
- **What starts a save:** the autosave, `/save-all`, the unload of a world and the stop. A leave and an unload also ask for one, at most one in 30 seconds. They ask with `autosave_ticks = 0` too.

What can still go wrong in a crash, as in vanilla:

- The crash comes between two files of one save. A stack that moved since the save before can then be in both files or in none.
- A file of a world or of the server does not write. The other files of the save are written. The file goes into the next save, and until then it holds an older moment.
- A stack that is on the cursor of a player during a save is in no file. A crash before the next save loses it.

**Files of players.** When the server cannot replace the file of a player, it writes the same data into the folder `unwritten` beside it, and the next join reads it there. The name of this second file has the hashes of the own file and of its `.dat_old` copy at that time. The server ignores the second file, and logs that, when the files have changed since. When the second place does not write either, for example because the disk is full, the save changes no file at all. The server tries again after 30 seconds then, and with the next autosave when the state is in the second place.

When the folder `unwritten` does not read, the server still writes the own files. A player cannot join until the folder reads, because a newer state can be in it.

The log and the operators get the error of a file one time, and a message when the file is written again.

**Items of a player that left.** From the copy of the state on, the inventory, the ender chest, the parrots on the shoulders and the chest of a ride give nothing and take nothing. A mod that still holds one of them reads empty stacks when it takes an item out. The chest of a boat or a minecart that unloads with its chunk does the same. The next session of the player and the vehicle that loads again have their own copy.

## Key Differences

| Feature | NeoForge | IronPumpkin |
| :--- | :--- | :--- |
| **Data of a level** | `SavedData`, level attachments | Level attachments, or `set-custom-data` of the world for a Wasm plugin. Both are in each save. |
| **`LevelEvent.Save`** | Fires in each `ServerLevel.save`, after the chunks and the saved data | `WorldSaveEvent` fires before the snapshot of an autosave, of `/save-all` and of the stop. What a handler stores is in this save. |
| **`LevelEvent.Unload`** | Fires in `stopServer`, after the last save | `WorldUnloadEvent` fires before the last snapshot, for an unloaded world and at the stop. What a handler stores is saved. |
| **`PlayerEvent.SaveToFile`** | Fires in `PlayerDataStorage.save`, also at the leave | Fires after a save wrote the file of the player. For a player that left it fires one time: after that save, or before the `PlayerEvent.LoadFromFile` of a join that comes first. |
| **Unload that fails** | Does not exist | The world goes back into the tick, and `WorldLoadEvent` fires again. |

## Move a stack

A plugin that moves items needs no special call. The server does not have to know who moved the stack, or from where: the next save has the source and the target from the same moment. This is true for a player, a container, an entity, an attachment and the custom data of a world.

Do the move in an event handler of the tick or in a command, in one step:

1. Remove the stack from its source.
2. Add it to its target.
3. Put no `await` between the two.

A save starts only at the end of a tick, so it cannot come between these two steps. A scheduled task runs beside the ticks: a save can come between two of its calls, and also between two steps with an `await`. A crash after such a save loses the stack in the order above. In the other order, it copies the stack.

Use `to-nbt` and `from-nbt` for the saved form of a stack.

## Wait for a save

`save-all` ends when all files are on the disk, or with an error. The save starts at the end of a tick, so a call that the tick waits for cannot wait for the save. This is the case in an event handler of the tick, in a command and in the write of an attachment. `save-all` returns an error there at once, and the save runs after the tick.

Call `save-all` from a scheduled task when you need its result (`schedule_delayed_task`). The same is true for `unload-world`.

## A file or a database of your own

The server does not know this file, so a crash can separate it from the world. Choose the order that loses a stack and never copies it:

- **The player takes a stack out:** remove the stack from the file, write the file to the disk (`fsync`), then give the stack to the player.
- **The player puts a stack in:** take the stack from the player, call `save-all` from a scheduled task, check that it has no error, then write the file.

A crash between the two steps loses the stack. To repair this, write a record with an id before the first step, and close the record after the last step. At the start, show the open records to an administrator. Never pay out an id twice.

Do not use the time of the file, and do not write the file only in the unload of the plugin: a crash does not unload a plugin.

The custom data of the world and the attachments do not have this problem. Use them when you can.

## Backups

`/save-off` stops all writes that the server starts itself. Players that leave and chunks that unload wait in memory until `/save-on`, so the memory grows with the area that the players visit. `/save-all flush` still writes, and it ends when all files are on the disk or with the errors of all parts. A world does not unload under `/save-off`. The stop of the server writes everything.

For a backup, run `/save-off`, then `/save-all flush`, copy the folder, and run `/save-on`.

**Before you copy a backup over a world**, stop the server and delete these two folders of the world:

- `players/data/unwritten`
- `players/advancements/unwritten`

A file in them can be newer than the backup, and a join would read it instead of the file from the backup. Delete them before the copy: the backup can have such files of its own, and they belong to it.
