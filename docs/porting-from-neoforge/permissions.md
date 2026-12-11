# Porting permission nodes from NeoForge

In NeoForge, a mod creates a `PermissionNode<T>` with a type from `PermissionTypes` (boolean, integer, string or component), a default resolver and optional dynamic context keys. It registers the node in `PermissionGatherEvent.Nodes` and reads it with `PermissionAPI.getPermission(player, node, contexts...)`. The default handler returns the value of the default resolver. A custom handler can use the node name, type, readable name and description.

In IronPumpkin, the `permissions` module of `ironpumpkin-mods` has the same nodes with Rust types.

| NeoForge | IronPumpkin |
| :--- | :--- |
| `new PermissionNode<>(modId, name, PermissionTypes.BOOLEAN, resolver)` | `PermissionNode::<bool>::new(mod_id, name, \|player, uuid, context\| ...)`. The value type is `bool`, `i32`, `String` or `TextComponent`. |
| `setInformation(name, description)` | `set_information(name, description)` |
| `PermissionDynamicContextKey<T>(type, name, serializer)` | `PermissionDynamicContextKey::<T>::new(name, serializer)`. Add it to a node with `with_dynamic`. |
| `key.createContext(value)` | `key.create_context(value)`. A resolver reads it with `context.value(&key)`. |
| `PermissionGatherEvent.Nodes#addNodes` | `PermissionApi::register(&node)`. A second node with the same name and type returns `PermissionError::Duplicate`. The same name with another type is another node, as `PermissionNode.equals` compares the name and the type. |
| `PermissionAPI.getPermission(player, node, ctx...)` | `api.get_permission(&player, &node, &[ctx])` |
| `PermissionAPI.getOfflinePermission(uuid, node, ctx...)` | `api.get_offline_permission(uuid, &node, &[ctx])` |
| `UnregisteredPermissionException` | `PermissionError::Unregistered` |

`PermissionApi::of` takes the `permission_manager` of the server and gives the same instance to every mod, as NeoForge has one `PermissionAPI`. A node that one mod registers resolves through the handle of another, and a node that two mods register with the same name and type is a duplicate. `register` adds the node to that manager as `modid:path`, the first dot of the name turned into a colon, with the default of no permission. The registry holds the manager weakly, so it does not keep the manager of a stopped server alive.

A boolean node reads the manager first. For an online player the check is `Player::has_permission`: an attachment of the player, a wildcard or parent grant such as `modid:*`, or the permission level of the player wins over the default resolver. Every online check fires `PlayerPermissionCheckEvent`, so a handler of that event can grant a node. A handler that denies a node wins over an attachment of the player that grants it. A node that no attachment, wildcard or event grants takes the default resolver. A wildcard that denies the node does not win, because the manager gives no way to tell a denial from the default. An integer, string or component node always takes the default resolver, as the default handler of NeoForge does.

A custom permission handler (`IPermissionHandler`, `PermissionGatherEvent.Handler`) has no counterpart: Pumpkin has one permission manager. Use its attachments to grant a node to a player. For an online player, a handler of `PlayerPermissionCheckEvent` changes the result of a check, which is the closest hook to a custom handler.
