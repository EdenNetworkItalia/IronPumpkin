use pumpkin_macros::{Event, cancellable};
use pumpkin_util::math::position::BlockPos;

/// An event that occurs when TNT is primed. `prime_reason` is one of the cause constants of
/// [`TNTPrimeEvent`].
#[cancellable]
#[derive(Event, Clone)]
pub struct TNTPrimeEvent {
    pub block_pos: BlockPos,
    pub prime_reason: String,
}

impl TNTPrimeEvent {
    /// Fire spread burns the TNT (`FireBlock.checkBurnOut`).
    pub const FIRE: &'static str = "FIRE";
    /// A neighbor signal powers the TNT (`TntBlock.onPlace`, `TntBlock.neighborChanged`).
    pub const REDSTONE: &'static str = "REDSTONE";
    /// A player lights the TNT with a flint and steel or a fire charge, or breaks an unstable
    /// TNT (`TntBlock.useItemOn`, `TntBlock.playerWillDestroy`).
    pub const PLAYER: &'static str = "PLAYER";
    /// A dispenser lights the TNT with a flint and steel (`FlintAndSteelDispenseItemBehavior`).
    pub const ITEM: &'static str = "ITEM";
    /// An explosion destroys the TNT (`TntBlock.wasExploded`).
    pub const EXPLOSION: &'static str = "EXPLOSION";
    /// A burning projectile hits the TNT (`TntBlock.onProjectileHit`).
    pub const PROJECTILE: &'static str = "PROJECTILE";

    #[must_use]
    pub const fn new(block_pos: BlockPos, prime_reason: String) -> Self {
        Self {
            block_pos,
            prime_reason,
            cancelled: false,
        }
    }
}
