# Porting permission nodes from NeoForge

In NeoForge, a mod creates a `PermissionNode<T>` with a type from `PermissionTypes` (boolean, integer, string or component), a default resolver and optional dynamic context keys. It registers the node in `PermissionGatherEvent.Nodes` and reads it with `PermissionAPI.getPermission(player, node, contexts...)`. The default handler returns the value of the default resolver. A custom handler can use the node name, type, readable name and description.

In IronPumpkin, the `permissions` module of `ironpumpkin-mods` has the same nodes with Rust types.

| NeoForge | IronPumpkin |
| :--- | :--- |
| `new PermissionNode<>(modId, name, PermissionTypes.BOOLEAN, resolver)` | `PermissionNode::<bool>::new(mod_id, name, \|player, uuid, context\| ...)`. The value type is `bool`, `i32`, `String` or `TextComponent`. |
| `setInformation(name, description)` | `set_information(name, description)` |
| `PermissionDynamicContextKey<T>(type, name, serializer)` | `PermissionDynamicContextKey::<T>::new(name, serializer)`. Add it to a node with `with_dynamic`. |
| `key.createContext(value)` | `key.create_context(value)`. A resolver reads it with `context.value(&key)`. |
| `PermissionGatherEvent.Nodes#addNodes` | `PermissionApi::register(&node)`. A second node with the same name returns `PermissionError::Duplicate`. |
| `PermissionAPI.getPermission(player, node, ctx...)` | `api.get_permission(&player, &node, &[ctx])` |
| `PermissionAPI.getOfflinePermission(uuid, node, ctx...)` | `api.get_offline_permission(uuid, &node, &[ctx])` |
| `UnregisteredPermissionException` | `PermissionError::Unregistered` |

`PermissionApi::new` takes the `permission_manager` of the server. `register` adds the node to that manager as `modid:path`, the first dot of the name turned into a colon, with the default of no permission. The default resolver decides, not the manager.

A boolean node reads the manager first: an attachment of the player for that node, or a wildcard or parent grant such as `modid:*`, wins over the default resolver. A wildcard that denies the node does not win, because the manager gives no way to tell a denial from the default. An integer, string or component node always takes the default resolver, as the default handler of NeoForge does.

A custom permission handler (`IPermissionHandler`, `PermissionGatherEvent.Handler`) has no counterpart: Pumpkin has one permission manager. Use its attachments to grant a node to a player.
