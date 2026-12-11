//! The damage container: the state of one damage sequence of a living entity.
//!
//! The container is created when a living entity takes a hit, travels with the hit through the
//! events (`LivingIncomingDamageEvent`, `LivingDamageEvent.Pre` and `.Post`) and holds the damage
//! after each reduction. A handler of the incoming event adds a [`ReductionFunction`] to a
//! [`Reduction`]: the function runs on the vanilla reduction value when the server computes that
//! reduction, and its result replaces the value. The sequence is the one of `NeoForge`
//! `DamageContainer`.

use std::sync::Arc;

use pumpkin_util::math::vector3::Vector3;

use super::DamageSource;

/// The damage of a hit that is not reduced in one step: the vanilla value of a reduction above it
/// means that the reduction did not happen (`LivingEntity.getDamageAfterMagicAbsorb`).
const NO_RESISTANCE_LIMIT: f32 = 3.402_823_5e37;

/// The post attack invulnerability of a hit that no handler changed.
const DEFAULT_INVULNERABILITY_TICKS: i32 = 20;

/// The kind of a damage reduction, `DamageContainer.Reduction` of `NeoForge`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reduction {
    /// Damage that the hurt cooldown took.
    Invulnerability,
    /// Damage that the armor took.
    Armor,
    /// Damage that the protection enchantments of the armor took.
    Enchantments,
    /// Damage that the active mob effects took, such as resistance.
    MobEffects,
    /// Damage that the absorption hearts took.
    Absorption,
    /// Damage that the entity resists by its own kind, such as the resistance of a witch.
    InnateResistance,
}

impl Reduction {
    /// Every reduction, in the order of the enum.
    pub const ALL: [Self; 6] = [
        Self::Invulnerability,
        Self::Armor,
        Self::Enchantments,
        Self::MobEffects,
        Self::Absorption,
        Self::InnateResistance,
    ];

    const fn index(self) -> usize {
        self as usize
    }
}

/// `IReductionFunction` of `NeoForge`: takes the container and the reduction so far, and returns
/// the new reduction.
pub type ReductionFunction = Arc<dyn Fn(&DamageContainer, f32) -> f32 + Send + Sync>;

/// The state of one damage sequence. See the [module](self) documentation.
#[derive(Clone)]
pub struct DamageContainer {
    original_damage: f32,
    new_damage: f32,
    reductions: [f32; 6],
    modifiers: [Vec<ReductionFunction>; 6],
    blocked_damage: f32,
    shield_damage: f32,
    post_attack_invulnerability_ticks: i32,
    should_cause_side_effects: bool,
    inflicted_damage: f32,
    source: Option<DamageSource>,
    /// The position that the damage comes from, for a damage without an entity.
    pub(crate) position: Option<Vector3<f64>>,
}

impl Default for DamageContainer {
    fn default() -> Self {
        Self::new(0.0)
    }
}

impl DamageContainer {
    /// A container for a hit of `original_damage`, before any reduction. A negative damage is 0,
    /// and an infinite damage or one that is not a number is the largest float, as vanilla
    /// `hurtServer` ends up with it.
    #[must_use]
    pub fn new(original_damage: f32) -> Self {
        let original_damage = if original_damage.is_nan() {
            f32::MAX
        } else {
            original_damage.clamp(0.0, f32::MAX)
        };
        Self {
            original_damage,
            new_damage: original_damage,
            reductions: [0.0; 6],
            modifiers: Default::default(),
            blocked_damage: 0.0,
            shield_damage: 0.0,
            post_attack_invulnerability_ticks: DEFAULT_INVULNERABILITY_TICKS,
            should_cause_side_effects: true,
            inflicted_damage: 0.0,
            source: None,
            position: None,
        }
    }

    /// The damage that the hit had before any change.
    #[must_use]
    pub const fn original_damage(&self) -> f32 {
        self.original_damage
    }

    /// The damage that the next step of the sequence uses. After `LivingDamageEvent.Pre`, the
    /// health takes it.
    #[must_use]
    pub const fn new_damage(&self) -> f32 {
        self.new_damage
    }

    /// Sets the damage that the next step of the sequence uses. A negative damage becomes 0, an
    /// infinite damage becomes the largest float as in vanilla `hurtServer`, and a damage that is
    /// not a number changes nothing.
    pub const fn set_new_damage(&mut self, damage: f32) {
        if !damage.is_nan() {
            self.new_damage = damage.max(0.0).min(f32::MAX);
        }
    }

    /// Adds `function` to the functions of `reduction`. The server runs the functions in the order
    /// of insertion on the vanilla reduction value, when it computes that reduction. A reduction
    /// that does not happen runs no function. Only a handler of the incoming event adds a function
    /// early enough for every reduction. A handler of `LivingDamageEvent.Pre` adds one for the
    /// absorption only.
    pub fn add_modifier(
        &mut self,
        reduction: Reduction,
        function: impl Fn(&Self, f32) -> f32 + Send + Sync + 'static,
    ) {
        self.modifiers[reduction.index()].push(Arc::new(function));
    }

    /// The damage that `reduction` took, after its functions. It is 0 until the server computes
    /// the reduction.
    #[must_use]
    pub const fn reduction(&self, reduction: Reduction) -> f32 {
        self.reductions[reduction.index()]
    }

    /// The damage that a shield blocked.
    #[must_use]
    pub const fn blocked_damage(&self) -> f32 {
        self.blocked_damage
    }

    /// The durability that the shield lost.
    #[must_use]
    pub const fn shield_damage(&self) -> f32 {
        self.shield_damage
    }

    /// The ticks of invulnerability that the entity gets after the hit.
    #[must_use]
    pub const fn post_attack_invulnerability_ticks(&self) -> i32 {
        self.post_attack_invulnerability_ticks
    }

    /// Sets the ticks of invulnerability that the entity gets after the hit. A negative value
    /// changes nothing.
    pub const fn set_post_attack_invulnerability_ticks(&mut self, ticks: i32) {
        if ticks >= 0 {
            self.post_attack_invulnerability_ticks = ticks;
        }
    }

    /// Whether the hit plays its sounds, gives knockback and shows the hurt animation.
    #[must_use]
    pub const fn should_cause_side_effects(&self) -> bool {
        self.should_cause_side_effects
    }

    pub const fn set_should_cause_side_effects(&mut self, side_effects: bool) {
        self.should_cause_side_effects = side_effects;
    }

    /// The damage after `LivingDamageEvent.Pre`, which the absorption and the health share. It is
    /// 0 before that event.
    #[must_use]
    pub const fn inflicted_damage(&self) -> f32 {
        self.inflicted_damage
    }

    /// The source of the damage. A container has it when a handler of the incoming event listens.
    #[must_use]
    pub const fn source(&self) -> Option<&DamageSource> {
        self.source.as_ref()
    }

    pub(crate) fn set_source(&mut self, source: DamageSource) {
        self.source = Some(source);
    }

    /// Records the damage that a shield blocked, and takes it from the damage.
    pub(crate) fn set_blocked_damage(&mut self, blocked_damage: f32, shield_damage: f32) {
        self.blocked_damage = blocked_damage;
        self.shield_damage = shield_damage;
        self.new_damage = (self.new_damage - blocked_damage).max(0.0);
    }

    /// Records `amount` as the vanilla value of `reduction`, runs the functions of `reduction` on
    /// it and takes the result from the damage. A function that returns a value that is not finite
    /// is skipped, and a reduction that is still not finite is 0: the damage would turn NaN or
    /// infinite. A negative reduction cannot take the damage past the largest float.
    pub(crate) fn set_reduction(&mut self, reduction: Reduction, amount: f32) {
        let functions = self.modifiers[reduction.index()].clone();
        let mut modified = amount;
        for function in &functions {
            let next = function(self, modified);
            if next.is_finite() {
                modified = next;
            }
        }
        if !modified.is_finite() {
            modified = 0.0;
        }
        self.reductions[reduction.index()] = modified;
        self.new_damage = (self.new_damage - modified).clamp(0.0, f32::MAX);
    }

    /// `set_reduction` for a reduction that a mob effect made: the vanilla server records only a
    /// resisted damage above 0 and below the limit of the float range.
    pub(crate) fn set_effect_reduction(&mut self, amount: f32) -> bool {
        let recorded = amount > 0.0 && amount < NO_RESISTANCE_LIMIT;
        if recorded {
            self.set_reduction(Reduction::MobEffects, amount);
        }
        recorded
    }

    /// Keeps the damage that the hit has after `LivingDamageEvent.Pre`.
    pub(crate) const fn capture_inflicted_damage(&mut self) {
        self.inflicted_damage = self.new_damage;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A container of 20 damage.
    fn container() -> DamageContainer {
        DamageContainer::new(20.0)
    }

    #[test]
    fn a_new_container_holds_the_original_damage_and_no_reduction() {
        let container = container();
        assert_eq!(container.original_damage(), 20.0);
        assert_eq!(container.new_damage(), 20.0);
        assert!(
            Reduction::ALL
                .iter()
                .all(|r| container.reduction(*r) == 0.0)
        );
        assert_eq!(container.post_attack_invulnerability_ticks(), 20);
        assert!(container.should_cause_side_effects());
    }

    #[test]
    fn the_invulnerability_reduction_takes_the_last_hit_from_the_damage() {
        let mut container = container();
        container.set_reduction(Reduction::Invulnerability, 8.0);
        assert_eq!(container.reduction(Reduction::Invulnerability), 8.0);
        assert_eq!(container.new_damage(), 12.0);
    }

    #[test]
    fn a_function_of_the_armor_reduction_changes_the_reduction_and_the_damage() {
        let mut container = container();
        container.add_modifier(Reduction::Armor, |_, reduction| reduction * 0.5);
        container.set_reduction(Reduction::Armor, 10.0);
        assert_eq!(container.reduction(Reduction::Armor), 5.0);
        assert_eq!(container.new_damage(), 15.0);
    }

    #[test]
    fn a_function_of_the_enchantment_reduction_changes_the_reduction_and_the_damage() {
        let mut container = container();
        container.add_modifier(Reduction::Enchantments, |_, reduction| reduction + 1.0);
        container.set_reduction(Reduction::Enchantments, 4.0);
        assert_eq!(container.reduction(Reduction::Enchantments), 5.0);
        assert_eq!(container.new_damage(), 15.0);
    }

    #[test]
    fn a_function_of_the_mob_effect_reduction_changes_the_reduction_and_the_damage() {
        let mut container = container();
        container.add_modifier(Reduction::MobEffects, |_, _| 0.0);
        assert!(container.set_effect_reduction(6.0));
        assert_eq!(container.reduction(Reduction::MobEffects), 0.0);
        assert_eq!(container.new_damage(), 20.0);
    }

    #[test]
    fn a_function_of_the_absorption_reduction_changes_the_split_with_the_health() {
        let mut container = container();
        container.add_modifier(Reduction::Absorption, |_, reduction| reduction * 2.0);
        container.set_reduction(Reduction::Absorption, 6.0);
        assert_eq!(container.reduction(Reduction::Absorption), 12.0);
        assert_eq!(container.new_damage(), 8.0);
    }

    #[test]
    fn a_function_of_the_innate_resistance_reduction_changes_the_damage() {
        let mut container = container();
        container.add_modifier(Reduction::InnateResistance, |_, reduction| reduction * 2.0);
        container.set_reduction(Reduction::InnateResistance, 3.0);
        assert_eq!(container.reduction(Reduction::InnateResistance), 6.0);
        assert_eq!(container.new_damage(), 14.0);
    }

    #[test]
    fn functions_of_one_reduction_run_in_insertion_order_and_a_function_sees_the_container() {
        let mut container = container();
        container.add_modifier(Reduction::Armor, |_, reduction| reduction + 2.0);
        container.add_modifier(Reduction::Armor, |container, reduction| {
            reduction * container.original_damage()
        });
        container.set_reduction(Reduction::Armor, 1.0);
        assert_eq!(container.reduction(Reduction::Armor), 60.0);
        assert_eq!(container.new_damage(), 0.0);
    }

    #[test]
    fn a_function_does_not_touch_another_reduction() {
        let mut container = container();
        container.add_modifier(Reduction::Armor, |_, _| 99.0);
        container.set_reduction(Reduction::Enchantments, 2.0);
        assert_eq!(container.reduction(Reduction::Enchantments), 2.0);
        assert_eq!(container.reduction(Reduction::Armor), 0.0);
    }

    #[test]
    fn a_function_that_returns_a_value_that_is_not_finite_is_skipped() {
        let mut container = container();
        container.add_modifier(Reduction::Armor, |_, _| f32::NAN);
        container.add_modifier(Reduction::Armor, |_, reduction| reduction + 1.0);
        container.set_reduction(Reduction::Armor, 3.0);
        assert_eq!(container.reduction(Reduction::Armor), 4.0);
        assert_eq!(container.new_damage(), 16.0);
    }

    #[test]
    fn a_reduction_never_takes_the_damage_below_zero() {
        let mut container = container();
        container.set_reduction(Reduction::Armor, 50.0);
        assert_eq!(container.new_damage(), 0.0);
    }

    #[test]
    fn a_negative_reduction_cannot_make_the_damage_infinite() {
        let mut container = container();
        container.set_new_damage(f32::MAX);
        container.add_modifier(Reduction::Armor, |_, _| -f32::MAX);
        container.set_reduction(Reduction::Armor, 1.0);
        assert_eq!(container.new_damage(), f32::MAX);
    }

    #[test]
    fn a_reduction_that_is_not_finite_takes_nothing_from_the_damage() {
        let mut container = container();
        container.set_reduction(Reduction::Enchantments, f32::NEG_INFINITY);
        container.set_reduction(Reduction::MobEffects, f32::NAN);
        assert_eq!(container.reduction(Reduction::Enchantments), 0.0);
        assert_eq!(container.reduction(Reduction::MobEffects), 0.0);
        assert_eq!(container.new_damage(), 20.0);
    }

    #[test]
    fn a_mob_effect_reduction_of_zero_or_the_float_limit_is_not_recorded() {
        let mut container = container();
        container.add_modifier(Reduction::MobEffects, |_, _| 5.0);
        assert!(!container.set_effect_reduction(0.0));
        assert!(!container.set_effect_reduction(f32::MAX));
        assert_eq!(container.reduction(Reduction::MobEffects), 0.0);
        assert_eq!(container.new_damage(), 20.0);
    }

    #[test]
    fn a_shield_takes_its_damage_from_the_damage() {
        let mut container = container();
        container.set_blocked_damage(8.0, 2.0);
        assert_eq!(container.blocked_damage(), 8.0);
        assert_eq!(container.shield_damage(), 2.0);
        assert_eq!(container.new_damage(), 12.0);
    }

    #[test]
    fn the_new_damage_is_never_negative_and_never_not_a_number() {
        let mut container = container();
        container.set_new_damage(-3.0);
        assert_eq!(container.new_damage(), 0.0);
        container.set_new_damage(7.0);
        container.set_new_damage(f32::NAN);
        assert_eq!(container.new_damage(), 7.0);
        container.set_new_damage(f32::INFINITY);
        assert_eq!(container.new_damage(), f32::MAX);
        container.set_new_damage(f32::NEG_INFINITY);
        assert_eq!(container.new_damage(), 0.0);
    }

    #[test]
    fn a_new_container_holds_the_original_damage_as_a_finite_non_negative_number() {
        for (given, expected) in [
            (-4.0, 0.0),
            (f32::NEG_INFINITY, 0.0),
            (f32::INFINITY, f32::MAX),
            (f32::NAN, f32::MAX),
        ] {
            let container = DamageContainer::new(given);
            assert_eq!(container.original_damage(), expected, "{given}");
            assert_eq!(container.new_damage(), expected, "{given}");
        }
    }

    #[test]
    fn the_inflicted_damage_is_the_damage_when_it_is_captured() {
        let mut container = container();
        container.set_new_damage(9.0);
        container.capture_inflicted_damage();
        container.set_reduction(Reduction::Absorption, 4.0);
        assert_eq!(container.inflicted_damage(), 9.0);
        assert_eq!(container.new_damage(), 5.0);
    }

    #[test]
    fn the_post_attack_invulnerability_ticks_reject_a_negative_value() {
        let mut container = container();
        container.set_post_attack_invulnerability_ticks(-1);
        assert_eq!(container.post_attack_invulnerability_ticks(), 20);
        container.set_post_attack_invulnerability_ticks(5);
        assert_eq!(container.post_attack_invulnerability_ticks(), 5);
    }
}
