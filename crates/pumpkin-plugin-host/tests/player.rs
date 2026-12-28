//! The player, recipe and team calls of a plugin on a real player: a change of a slot or of the
//! experience is one step, and the work that fires events waits for the end of the guest call.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

use std::{
    marker::PhantomData,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc,
    },
    time::Duration,
};

use ironpumpkin_test_support as support;
use pumpkin_core::{
    entity::player::Player as CorePlayer,
    net::java::neoforge::NegotiatedState,
    plugin::{
        BoxFuture, EventHandler, EventPriority, Payload,
        api::events::player::{
            permissions_changed::PermissionsChangedEvent, player_item_damage::PlayerItemDamageEvent,
        },
        guest_call::{self, GuestCall},
    },
    server::Server,
    world::scoreboard::{CollisionRule, NameTagVisibility, Team},
};
use pumpkin_data::{
    item::Item,
    item_stack::ItemStack,
    sound::{Sound, SoundCategory},
    statistic::{CustomStatistic, StatisticCategory},
};
use pumpkin_inventory::{Inventory, player::player_inventory::PlayerInventory};
use pumpkin_plugin_host::{
    HostContext,
    common::BlockPos,
    permission::PermissionLevel,
    player::{Player, ServerLink},
    recipe::{Ingredient, RecipeManager, ShapelessRecipe},
    scoreboard::{Scoreboard, ScoreboardProvider},
    status_effect::StatusEffectType,
    world_living::EquipmentSlot,
};
use pumpkin_protocol::{
    java::{client::play::CUpdateRecipes, packet_decoder::TCPNetworkDecoder},
    packet::MultiVersionJavaPacket,
};
use pumpkin_util::{
    GameMode, Hand, PermissionLvl,
    text::{TextComponent, color::NamedColor},
};

const ROUNDS: u32 = 20_000;

fn context() -> HostContext<'static> {
    HostContext {
        server: Some(support::server()),
        name: None,
        plugin_context: None,
        commands: None,
        task_owner: None,
        goal_callbacks: None,
        generators: None,
        cache_dir: None,
        permissions: &[],
        block_data_reads: None,
    }
}

fn player(name: &str) -> (Arc<CorePlayer>, Player) {
    let core = support::player(name);
    (core.clone(), Player(core))
}

struct Blocking<E, F>(F, PhantomData<fn() -> E>);

impl<E, F> EventHandler<E> for Blocking<E, F>
where
    E: Payload + Send + Sync + 'static,
    F: Fn(&mut E) + Send + Sync,
{
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut E,
    ) -> BoxFuture<'a, ()> {
        (self.0)(event);
        Box::pin(async {})
    }
}

fn on<E, F>(handler: F)
where
    E: Payload + Send + Sync + 'static,
    F: Fn(&mut E) + Send + Sync + 'static,
{
    support::server().plugin_manager.register_with::<E, _>(
        Arc::new(Blocking(handler, PhantomData)),
        EventPriority::Normal,
        true,
        false,
    );
}

fn stone(count: u8) -> pumpkin_plugin_host::player::ItemStack {
    Arc::new(tokio::sync::Mutex::new(ItemStack::new(count, &Item::STONE)))
}

/// Calls `change` for each round while `other` runs for each round on another thread.
fn race(change: impl Fn(), other: impl Fn() + Sync) {
    std::thread::scope(|scope| {
        scope.spawn(|| (0..ROUNDS).for_each(|_| other()));
        (0..ROUNDS).for_each(|_| change());
    });
}

/// A plugin sets one stone each round while a click takes what the slot holds.
fn set_beside_a_click(inventory: &dyn Inventory, slot: usize, set: impl Fn()) {
    let taken = AtomicU32::new(0);
    race(set, || {
        let stack = inventory.remove_stack(slot);
        taken.fetch_add(u32::from(stack.item_count), Ordering::Relaxed);
    });
    let left = u32::from(inventory.get_stack(slot).item_count);
    assert!(taken.load(Ordering::Relaxed) + left <= ROUNDS);
}

#[test]
fn a_set_beside_a_click_makes_no_second_copy() {
    let _serial = support::serial();
    let (core, player) = player("SetRace");
    let inventory = core.inventory();
    set_beside_a_click(inventory.as_ref(), 0, || {
        player.set_item_in_hand(Hand::Right, Some(stone(1)));
    });
    set_beside_a_click(inventory.as_ref(), PlayerInventory::OFF_HAND_SLOT, || {
        player.set_item_in_hand(Hand::Left, Some(stone(1)));
    });
    set_beside_a_click(inventory.as_ref(), 12, || {
        player.set_inventory_item(12, Some(stone(1)));
    });
    let chest = core.ender_chest_inventory();
    set_beside_a_click(chest.as_ref(), 3, || {
        support::RUNTIME.block_on(player.set_ender_chest_item(3, Some(stone(1))));
    });
}

#[test]
fn a_set_replaces_the_stack_of_the_slot() {
    let _serial = support::serial();
    let (core, player) = player("SetSlot");
    player.set_inventory_item(9, Some(stone(7)));
    assert_eq!(core.inventory().get_stack(9).item_count, 7);
    player.set_inventory_item(9, None);
    assert!(core.inventory().get_stack(9).is_empty());
    // Slot 200 does not exist.
    player.set_inventory_item(200, Some(stone(7)));
}

/// The levels and the points that a player spends during the call do not come back.
#[test]
fn a_set_of_the_progress_gives_no_spent_experience_back() {
    let _serial = support::serial();
    let (core, player) = player("ProgressRace");
    core.experience_level
        .store(ROUNDS as i32, Ordering::Relaxed);
    core.experience_points
        .store(ROUNDS as i32, Ordering::Relaxed);
    race(
        || player.set_experience_progress(0.5),
        || {
            core.experience_level.fetch_sub(1, Ordering::Relaxed);
            core.experience_points.fetch_sub(1, Ordering::Relaxed);
        },
    );
    assert_eq!(player.get_experience_level(), 0);
    assert_eq!(player.get_experience_points(), 0);
    assert!((player.get_experience_progress() - 0.5).abs() < f32::EPSILON);
}

#[test]
fn a_set_of_the_points_gives_no_spent_level_back() {
    let _serial = support::serial();
    let (core, player) = player("PointsRace");
    core.experience_level
        .store(ROUNDS as i32, Ordering::Relaxed);
    race(
        || player.set_experience_points(5),
        || {
            core.experience_level.fetch_sub(1, Ordering::Relaxed);
        },
    );
    assert_eq!(player.get_experience_level(), 0);
    assert_eq!(player.get_experience_points(), 5);
}

/// A plugin that hears "broke" can give a new item: a handler that moves the item must not cause it.
#[test]
fn an_item_that_a_damage_handler_moves_did_not_break() {
    let _serial = support::serial();
    let (core, player) = player("DamageMove");
    core.inventory()
        .set_stack(0, ItemStack::new(1, &Item::IRON_PICKAXE));
    on::<PlayerItemDamageEvent, _>(|event| {
        if event.player.gameprofile.name == "DamageMove" {
            let inventory = event.player.inventory();
            let moved = inventory.remove_stack(0);
            inventory.set_stack(20, moved);
        }
    });

    assert!(!player.damage_held_item(1));
    assert_eq!(
        core.inventory().get_stack(20).item.id,
        Item::IRON_PICKAXE.id
    );

    core.inventory()
        .set_stack(0, ItemStack::new(1, &Item::IRON_PICKAXE));
    assert!(!player.damage_item_in_slot(EquipmentSlot::MainHand, 1));
}

#[test]
fn an_item_without_durability_left_breaks() {
    let _serial = support::serial();
    let (core, player) = player("DamageBreak");
    core.inventory()
        .set_stack(0, ItemStack::new(1, &Item::IRON_PICKAXE));
    assert!(!player.damage_held_item(1));
    assert!(player.damage_held_item(10_000));
    assert!(core.inventory().get_stack(0).is_empty());
}

#[test]
fn a_handler_cancels_the_permission_level_of_a_plugin() {
    let _serial = support::serial();
    let (core, player) = player("LevelCancel");
    on::<PermissionsChangedEvent, _>(|event| {
        if event.player.gameprofile.name == "LevelCancel" {
            event.cancelled = event.new_level == PermissionLvl::Four;
        }
    });
    player
        .set_permission_level(&context(), PermissionLevel::Two)
        .unwrap();
    assert_eq!(core.permission_lvl.load(), PermissionLvl::Two);
    player
        .set_permission_level(&context(), PermissionLevel::Four)
        .unwrap();
    assert_eq!(core.permission_lvl.load(), PermissionLvl::Two);
}

/// Runs `call` on another thread while a command holds the gate of the tick, and checks that the
/// game mode of `player` changes only after the end of that command.
fn waits_for_the_running_command(player: &Arc<CorePlayer>, call: impl FnOnce() + Send) {
    let (held, is_held) = mpsc::channel();
    let ended = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            support::server()
                .run_between_ticks_blocking(|| {
                    held.send(()).unwrap();
                    std::thread::sleep(Duration::from_millis(300));
                    assert_eq!(player.gamemode.load(), GameMode::Survival);
                    ended.store(true, Ordering::SeqCst);
                })
                .unwrap();
        });
        is_held.recv().unwrap();
        call();
        assert!(ended.load(Ordering::SeqCst));
    });
    assert_eq!(player.gamemode.load(), GameMode::Creative);
}

#[test]
fn a_command_of_a_player_runs_between_two_ticks() {
    let _serial = support::serial();
    let (core, player) = player("CommandGate");
    core.permission_lvl.store(PermissionLvl::Four);
    waits_for_the_running_command(&core, || {
        assert!(
            player
                .perform_command(&context(), "/gamemode creative")
                .unwrap()
        );
    });

    core.set_gamemode(GameMode::Survival);
    waits_for_the_running_command(&core, || {
        player.chat(&context(), "/gamemode creative").unwrap();
    });
}

type Work = (String, Box<dyn FnOnce() + Send>);

/// A guest call that keeps the deferred work, as the store does until the guest returns.
#[derive(Default)]
struct Queue(Mutex<Vec<Work>>);

impl GuestCall for Queue {
    fn defer(&self, label: &str, run: Box<dyn FnOnce() + Send>) {
        self.0.lock().unwrap().push((label.to_owned(), run));
    }

    fn plugin(&self) -> &'static str {
        "queue"
    }

    fn give_way(&self) {}

    fn handler(&self) -> Option<u64> {
        None
    }
}

/// A synchronous import holds the root permit, so an event that it fires at once waits for a Wasm
/// handler that waits for the permit.
#[test]
fn the_imports_that_fire_events_wait_for_the_end_of_the_guest_call_in_call_order() {
    let _serial = support::serial();
    let (core, player) = player("DeferOrder");
    let queue = Arc::new(Queue::default());
    let call: Arc<dyn GuestCall> = queue.clone();
    let (sound, category) = (Sound::BlockStoneBreak, SoundCategory::Blocks);
    let pos = BlockPos { x: 0, y: 120, z: 0 };

    guest_call::enter(&call, || {
        player.play_sound(Ok(sound), category, 1.0, 1.0).unwrap();
        player
            .play_sound_at((0.0, 0.0, 0.0), Ok(sound), category, 1.0, 1.0)
            .unwrap();
        player.stop_sound(Some(Ok(sound)), None).unwrap();
        player.play_custom_sound("a:b", category, 1.0, 1.0);
        player.play_custom_sound_at((0.0, 0.0, 0.0), "a:b", category, 1.0, 1.0);
        player.stop_custom_sound(Some("a:b".to_owned()), None);
        player.stop_all_sounds();
        player.open_sign_editor(pos, true);
        player.set_velocity((0.0, 0.5, 0.0));
        player.apply_knockback(0.5, 1.0, 0.0);
        player.set_server_links(Vec::<ServerLink>::new());
        player.remove_effect(StatusEffectType::Speed);
        player.clear_effects();
        player.set_statistic(StatisticCategory::Mined, 1, 5);
        player.increment_statistic(StatisticCategory::Mined, 1, 2);
        player.set_custom_statistic(CustomStatistic::Jump, 5);
        player.increment_custom_statistic(CustomStatistic::Jump, 2);
        player.sleep(pos);
        assert_eq!(core.get_stat(StatisticCategory::Mined, 1), 0);
        assert!(core.sleeping_bed_pos.load().is_none());
    });

    let work = std::mem::take(&mut *queue.0.lock().unwrap());
    let imports: Vec<_> = work
        .iter()
        .map(|(label, _)| label.as_str())
        .filter(|label| label.starts_with("player "))
        .collect();
    assert_eq!(
        imports,
        [
            "player play-sound block.stone.break",
            "player play-sound-at block.stone.break",
            "player stop-sound",
            "player play-custom-sound a:b",
            "player play-custom-sound-at a:b",
            "player stop-custom-sound",
            "player stop-all-sounds",
            "player open-sign-editor",
            "player set-velocity",
            "player apply-knockback",
            "player set-server-links",
            "player remove-effect",
            "player clear-effects",
            "player set-statistic",
            "player increment-statistic",
            "player set-custom-statistic",
            "player increment-custom-statistic",
            "player sleep",
        ]
    );
    for (_, run) in work {
        run();
    }
    assert_eq!(core.get_stat(StatisticCategory::Mined, 1), 7);
    assert_eq!(core.get_custom_stat(CustomStatistic::Jump), 7);
    assert!(core.sleeping_bed_pos.load().is_some());
}

/// The plugin API reads a team without a colour as white. A plugin that writes the settings back
/// does not give it one.
#[test]
fn an_update_keeps_a_team_without_a_colour() {
    let _serial = support::serial();
    let world = support::world();
    let name = "colourless";
    let team = Team {
        name: name.to_owned(),
        display_name: TextComponent::text(name),
        options: 0,
        nametag_visibility: NameTagVisibility::Always,
        death_message_visibility: NameTagVisibility::Never,
        collision_rule: CollisionRule::Always,
        color: None,
        player_prefix: TextComponent::text(""),
        player_suffix: TextComponent::text(""),
        players: Vec::new(),
    };
    let stored = || {
        let scoreboard = world
            .scoreboard
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let team = scoreboard.get_team(name).unwrap();
        (team.color, team.death_message_visibility)
    };
    world
        .scoreboard
        .lock()
        .unwrap()
        .add_team(world.as_ref(), team);

    let scoreboard = Scoreboard(ScoreboardProvider::World(world.clone()));
    let settings = scoreboard.get_team(name).unwrap();
    assert_eq!(settings.color, NamedColor::White);
    scoreboard.update_team(name.to_owned(), settings);
    assert_eq!(stored(), (None, NameTagVisibility::Never));

    let mut settings = scoreboard.get_team(name).unwrap();
    settings.color = NamedColor::Red;
    scoreboard.update_team(name.to_owned(), settings);
    assert_eq!(stored(), (Some(NamedColor::Red), NameTagVisibility::Never));
}

/// A player that is online already learns the recipe.
#[test]
fn a_recipe_of_a_plugin_reaches_the_players() {
    let _serial = support::serial();
    let (_player, peer) = support::player_with_peer("RecipeSync", NegotiatedState::default());
    let mut peer = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let manager = RecipeManager(support::server().recipe_manager.clone());
    let recipe = ShapelessRecipe {
        ingredients: vec![Ingredient::Item("minecraft:dirt".to_owned())],
        output: stone(1),
        group: None,
        category: None,
    };

    support::RUNTIME.block_on(async {
        manager
            .register_shapeless(&context(), "test:synced".to_owned(), recipe)
            .await
            .unwrap();
        let id = CUpdateRecipes::to_id(pumpkin_data::packet::CURRENT_MC_VERSION);
        let sync = async { while peer.get_raw_packet().await.unwrap().id != id {} };
        tokio::time::timeout(support::SLOW_RUNNER, sync)
            .await
            .unwrap();
    });
}
