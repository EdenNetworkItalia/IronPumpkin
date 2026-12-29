# Spec Delta

## Purpose

Lets a ported mod force chunks to load per mod, with the behaviour of `TicketController` and `RegisterTicketControllersEvent`, and keeps the tickets in the world save.

## ADDED Requirements

### Requirement: Vanilla forced chunks save
The server SHALL save the vanilla forced chunks of each world and load them again. Status: M4 wave 10 (#190).

#### Scenario: A forced chunk
- **WHEN** an operator forces a chunk with `/forceload add`, the server stops, and the server starts again
- **THEN** the chunk is still forced

### Requirement: Register a ticket controller
A mod SHALL register a ticket controller with a unique id in `RegisterTicketControllersEvent`. A controller MAY have a validation callback. A second controller with the same id SHALL fail the registration. Status: planned (task 6.16).

#### Scenario: Register
- **WHEN** a mod registers the controller `examplemod:loaders`
- **THEN** the mod gets a controller handle

#### Scenario: A duplicate id
- **WHEN** two mods register the controller id `examplemod:loaders`
- **THEN** the second registration fails

### Requirement: Force a chunk
A controller SHALL add and remove a ticket for a chunk with a block position owner, an entity owner or a UUID owner. Each call SHALL take the `forceNaturalSpawning` flag. A chunk with a ticket SHALL stay loaded and SHALL tick when no player is in range. A chunk with a `forceNaturalSpawning` ticket SHALL count for natural spawning, as a player chunk does. A mod ticket SHALL NOT be a `/forceload` entry. Status: planned (task 6.16).

#### Scenario: A loader block
- **WHEN** a mod adds a ticket for a chunk with a block owner and all players leave
- **THEN** the chunk stays loaded and its block entities tick

#### Scenario: A ticket that forces natural spawning
- **WHEN** a ticket with `forceNaturalSpawning` holds a chunk and no player is in range
- **THEN** `count_natural_spawn_chunks` includes that chunk

#### Scenario: Remove
- **WHEN** the mod removes the ticket and no other ticket or player holds the chunk
- **THEN** the chunk unloads

#### Scenario: Two owners
- **WHEN** two owners hold a ticket on one chunk and one owner removes its ticket
- **THEN** the chunk stays loaded

#### Scenario: The forceload command
- **WHEN** a mod ticket holds a chunk and an operator runs `/forceload remove all` and `/forceload query`
- **THEN** the chunk stays loaded, and the query does not list it

### Requirement: Save and load
The server SHALL save the tickets of the controllers with each world, in the vanilla ticket file under the key `neo_ticket_data`. The value SHALL have the NeoForge form, a list with one entry per controller. The scenario "The saved form" gives the fields. Status: planned (task 6.16).

#### Scenario: The saved form
- **WHEN** a controller holds a ticket with a block owner and the world saves
- **THEN** its entry has the fields of the table

| Field | Value |
|:--|:--|
| `controller` | the id of the controller |
| `block_chunks` | a list of `{position, tickets}`, with a block position; may be absent when empty |
| `entity_chunks` | a list of `{uuid, tickets}`, with a UUID as an int array; may be absent when empty |
| `tickets` of both lists | `{normal, natural_spawning}`: two long arrays of chunk positions; each may be absent when empty |

#### Scenario: Reload
- **WHEN** a mod holds tickets, the server stops, and the server starts again
- **THEN** the validation callback receives the saved tickets for each world

#### Scenario: A NeoForge save
- **WHEN** a world saved by NeoForge `26.4.1.5-beta` has the tickets of `examplemod:loaders`, and the server loads it with that controller registered
- **THEN** the validation callback receives those tickets, and the next save holds them in the same form

### Requirement: Tickets of an absent mod
At the read of the tickets, the server SHALL set aside each entry whose controller is not registered, before a validation callback runs. Such an entry SHALL load no chunk, and each write of the ticket file SHALL hold it unchanged. The server SHALL log this warning once per entry, with the controller id for `{}`: `Found chunk loading data for controller id {} which is currently not available or active - it stays in the level save and loads no chunk.` Status: planned (task 6.16).

#### Scenario: A removed mod
- **WHEN** a world with tickets of `examplemod` loads in a modpack without it
- **THEN** the world loads, the log has one warning per controller of `examplemod` in that world, no chunk loads for those tickets, and the next write of the ticket file has the same entry for each of these controllers

#### Scenario: The mod returns
- **WHEN** a world ran and saved without `examplemod`, and the mod is in the pack again
- **THEN** its validation callback receives the old tickets, and the tickets that it keeps load their chunks

### Requirement: Validation callback
After the server reads the tickets of a world, it SHALL call the callback of each controller that has a saved ticket in that world. The callback SHALL receive the saved tickets of its controller only, and MAY remove a ticket. After all callbacks, the server SHALL activate the tickets that remain. A controller without a callback SHALL keep all its saved tickets. Status: planned (task 6.16).

#### Scenario: Remove a stale ticket
- **WHEN** the callback removes the ticket of a block that no longer exists
- **THEN** that ticket does not load its chunk

### Requirement: Tickets are server-only
A `Display` connection and a `Real` connection SHALL receive no data of a ticket. Status: planned (task 6.16).

#### Scenario: A client joins
- **WHEN** a client joins a world with mod tickets
- **THEN** the join succeeds and the client sees the chunks that load
