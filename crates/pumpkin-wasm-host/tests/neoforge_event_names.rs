//! The event names that `neoforge-events.wit` gives in the comments of its functions are the names
//! that the host registers.

use pumpkin_wasm_host::events::neoforge_event_name;

/// The name in the comment line above each function that reads the data of an event.
fn documented_names() -> Vec<&'static str> {
    let wit = include_str!("../../pumpkin-plugin-wit/v0.2/neoforge-events.wit");
    let lines: Vec<&str> = wit.lines().map(str::trim).collect();
    lines
        .windows(2)
        .filter(|pair| pair[1].starts_with("get-"))
        .filter_map(|pair| pair[0].strip_prefix("/// `")?.strip_suffix('`'))
        .collect()
}

#[test]
fn the_host_knows_each_documented_name() {
    let names = documented_names();
    assert_eq!(names.len(), 97, "the events with data");
    for name in names
        .into_iter()
        .chain(["TagsUpdatedEventServerDataLoad", "GameShuttingDownEvent"])
    {
        assert_eq!(neoforge_event_name(name), Some(name));
    }
}

#[test]
fn the_host_refuses_another_name() {
    assert_eq!(neoforge_event_name("BlockBreakEvent"), None);
    assert_eq!(neoforge_event_name("block-break"), None);
}
