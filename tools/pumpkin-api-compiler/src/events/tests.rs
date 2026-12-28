use super::*;

#[test]
fn core_event_inventory() {
    let events = collect().unwrap();
    for event in events.values() {
        assert_eq!(
            event.fields.iter().any(|f| f.name == "cancelled"),
            event.cancellable,
            "{}",
            event.path
        );
    }

    let join = &events["PlayerJoinEvent"];
    assert_eq!(
        join.path,
        "pumpkin_core::plugin::api::events::player::player_join::PlayerJoinEvent"
    );
    assert!(join.docs.as_ref().unwrap().contains("joining"));
    let fields: Vec<_> = join.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(fields, ["player", "join_message", "cancelled"]);
    assert_eq!(
        join.fields[0].ty,
        Type::Named {
            path: "std::sync::Arc".into(),
            args: vec![Type::named("pumpkin_core::entity::player::Player")],
        }
    );
    assert_eq!(join.fields[2].ty, Type::named("bool"));
    assert!(events.contains_key("ChunkLoad"));
    assert!(!events.contains_key("ServerListPingAddress"));
    assert!(events.contains_key("PacketReceivedEvent"));
    assert!(events.contains_key("PacketSentEvent"));

    let field = |event: &str, name: &str| {
        &events[event]
            .fields
            .iter()
            .find(|f| f.name == name)
            .unwrap()
            .ty
    };
    assert_eq!(
        *field("PrepareItemEnchantEvent", "level_requirements"),
        Type::Array {
            element: Box::new(Type::named("i32")),
            len: 3
        }
    );
    assert_eq!(
        *field("PacketSentEvent", "packet"),
        Type::Named {
            path: "std::sync::Arc".into(),
            args: vec![Type::Dyn(vec![
                "std::any::Any".into(),
                "Send".into(),
                "Sync".into()
            ])],
        }
    );
    assert_eq!(
        *field("EnchantItemEvent", "enchantments_to_add"),
        Type::Named {
            path: "Vec".into(),
            args: vec![Type::Tuple(vec![
                Type::Reference {
                    lifetime: Some("'static".into()),
                    mutable: false,
                    target: Box::new(Type::named("pumpkin_data::Enchantment")),
                },
                Type::named("i32")
            ])],
        }
    );
}

#[test]
fn grouped_imports_and_aliases() {
    let file = syn::parse_file(
        "use crate::{entity::player::{self as players, Player as P}, world::{self, World}};",
    )
    .unwrap();
    let names = Names::new("example::host", &file.items);
    let ty = syn::parse_quote!(Option<Vec<(P, World, players::Player, world::World)>>);
    let expected = syn::parse_quote!(
        Option<
            Vec<(
                example::entity::player::Player,
                example::world::World,
                example::entity::player::Player,
                example::world::World
            )>,
        >
    );
    assert_eq!(names.lower(&ty).unwrap(), names.lower(&expected).unwrap());
}

#[test]
fn invalid_events_report_the_source() {
    for (source, reason) in [
        (
            "#[cancellable] struct Bad { cancelled: bool }",
            "already adds cancelled",
        ),
        ("struct Bad { value: *const u8 }", "Bad.value"),
        ("struct Bad { #[cfg(unix)] platform: u8 }", "conditional"),
        ("struct Bad(u8);", "named fields"),
    ] {
        let item = syn::parse_str(source).unwrap();
        let err = parse_event(&item, "test::Bad".into(), &Names::default()).unwrap_err();
        assert!(err.contains(reason), "{err}");
    }
}

#[test]
fn discovery_uses_the_derive_and_dispatch_name() {
    let file = syn::parse_file(
        r#"
        #[cfg(test)]
        mod tests { #[derive(Event)] struct Ignored {} }
        mod first {
            struct HelperEvent {}
            #[derive(Clone, pumpkin_macros::Event)]
            struct Tick {}
        }
        mod second {
            #[derive(Event)]
            struct Tick {}
        }
    "#,
    )
    .unwrap();
    let mut events = BTreeMap::new();
    let error = visit(Path::new("."), "test", &file.items, &mut events).unwrap_err();
    assert_eq!(events.len(), 1);
    assert!(error.contains("test::first::Tick") && error.contains("test::second::Tick"));
}

#[test]
fn writeback_annotations() {
    let policy = |source: &str| {
        let item = syn::parse_str(source).unwrap();
        parse_event(&item, "test::Tick".into(), &Names::default()).map(|e| e.writeback)
    };
    assert_eq!(policy("struct Tick {}").unwrap(), Writeback::Replace);
    assert_eq!(
        policy("#[cancellable] #[event(cancel_only)] struct Tick {}").unwrap(),
        Writeback::Only(vec!["cancelled".into()])
    );
    assert_eq!(policy(r#"#[event(writeback = "selective")] struct Tick { first: i32, #[event(writable)] next: i32 }"#).unwrap(), Writeback::Only(vec!["next".into()]));
    for source in [
        "#[event(cancel_only)] struct Tick {}",
        "#[event()] struct Tick {}",
        r#"struct Tick { #[event(hidden = "unknown")] field: bool }"#,
        r#"struct Tick { #[event(default = "none")] #[event(writable)] field: bool }"#,
        "struct Tick { #[event(writable)] field: bool }",
        "#[cancellable] #[event(cancel_only)] struct Tick { #[event(writable)] field: bool }",
        "#[cancellable] #[event(cancel_only)] #[event(cancel_only)] struct Tick {}",
        r#"#[event(writeback = "typo")] struct Tick {}"#,
    ] {
        assert!(
            policy(source).unwrap_err().contains("test::Tick"),
            "{source}"
        );
    }
}

#[test]
fn aliased_event_macros_preserve_cancellation() {
    let file = syn::parse_file(
        "
        use pumpkin_macros::{Event as PayloadEvent, cancellable as cancel};
        #[cancel]
        #[derive(PayloadEvent, Clone)]
        #[event(cancel_only)]
        struct Tick {}
    ",
    )
    .unwrap();
    let mut events = BTreeMap::new();
    visit(Path::new("."), "test", &file.items, &mut events).unwrap();
    assert_eq!(events["Tick"].fields[0].name, "cancelled");
}

fn conversion_of(source: &str) -> (Vec<(String, String)>, String) {
    let item = syn::parse_str(source).unwrap();
    let event = parse_event(&item, "test::TickEvent".into(), &Names::default()).unwrap();
    let resolved = projection::resolve_event("TickEvent", &event).unwrap();
    resolved.validate().unwrap();
    let record = resolved
        .fields
        .iter()
        .map(|field| (field.name.clone(), field.ty.to_string()))
        .collect();
    let conversion = conversion::generate(&resolved).unwrap();
    (record, conversion.replace(' ', ""))
}

fn record(fields: &[(&str, &str)]) -> Vec<(String, String)> {
    fields
        .iter()
        .map(|(name, ty)| ((*name).into(), (*ty).into()))
        .collect()
}

#[test]
fn native_fields_stay_out_of_the_record_and_survive_a_write() {
    // `Unmapped` has no WIT form, so a native field must not reach the type mapping.
    let (fields, conversion) = conversion_of(
        "#[cancellable] struct TickEvent { first: i32, #[event(native)] kept: Unmapped, last: bool }",
    );
    assert_eq!(
        fields,
        record(&[("first", "s32"), ("last", "bool"), ("cancelled", "bool")])
    );
    assert!(
        conversion.contains(
            "(self.first,self.last,self.cancelled,)=(data.first,data.last,data.cancelled,);"
        ),
        "{conversion}"
    );
    assert!(!conversion.contains("kept"), "{conversion}");
    assert!(!conversion.contains("*self="), "{conversion}");
}

#[test]
fn accessor_fields_use_the_methods_of_the_event() {
    let (fields, conversion) = conversion_of(
        r#"struct TickEvent { first: i32, #[event(accessor = "f32")] damage: Container }"#,
    );
    assert_eq!(fields, record(&[("first", "s32"), ("damage", "f32")]));
    assert!(
        conversion.contains("damage:self.damage().to_owned()"),
        "{conversion}"
    );
    assert!(
        conversion
            .contains("letdamage=data.damage;(self.first,)=(data.first,);self.set_damage(damage);"),
        "{conversion}"
    );

    let (_, conversion) = conversion_of(
        r#"#[event(writeback = "selective")] struct TickEvent { first: i32, #[event(accessor = "i32")] amount: i32 }"#,
    );
    assert!(
        conversion.contains("letamount=data.amount;()=();self.set_amount(amount);"),
        "{conversion}"
    );

    let (_, conversion) = conversion_of(
        r#"#[cancellable] #[event(cancel_only)] struct TickEvent { #[event(accessor = "i32")] amount: i32 }"#,
    );
    assert!(!conversion.contains("set_amount"), "{conversion}");
    assert!(
        conversion.contains("(self.cancelled,)=(data.cancelled,);"),
        "{conversion}"
    );

    let item =
        syn::parse_str(r#"struct Tick { #[event(accessor = "not a type")] damage: Container }"#)
            .unwrap();
    let error = parse_event(&item, "test::Tick".into(), &Names::default()).unwrap_err();
    assert!(error.contains("test::Tick.damage"), "{error}");
}
