//! The `event-type` enum of the v0.2 WIT is public and a case is its index, so a new case goes at
//! the end: the cases that master mirrors keep their index.

#![expect(clippy::expect_used, reason = "a test fails on the first missing part")]

fn event_type_cases() -> Vec<String> {
    let wit = include_str!("../../pumpkin-plugin-wit/v0.2/event.wit");
    let start =
        wit.find("enum event-type {").expect("the event-type enum") + "enum event-type {".len();
    let body = &wit[start..];
    let body = &body[..body.find('}').expect("the end of the event-type enum")];
    body.split(',')
        .map(str::trim)
        .filter(|case| !case.is_empty())
        .map(str::to_owned)
        .collect()
}

#[test]
fn the_event_type_cases_that_master_mirrors_keep_their_index() {
    let cases = event_type_cases();

    assert_eq!(
        cases[372..377],
        [
            "block-event-farmland-trample",
            "entity-event-entering-section",
            "entity-event-entity-constructing",
            "level-event-create-spawn-position",
            "crop-grow-event-pre",
        ]
    );
    assert_eq!(
        cases[377..],
        [
            "living-equipment-change",
            "can-continue-sleeping",
            "xp-orb-targeting",
            "player-event-clone",
            "advancement-event-advancement-progress",
            "player-negotiation",
            "living-drops",
        ]
    );
}
