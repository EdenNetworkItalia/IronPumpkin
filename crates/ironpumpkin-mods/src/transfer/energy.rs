//! The energy handler wrappers and the functions of `EnergyHandlerUtil`.

use std::sync::Arc;

use super::{
    EnergyHandler, Transaction, TransactionContext, TransactionError, util::redstone_signal,
};

/// The largest amount of a handler, `Long.MAX_VALUE` in `NeoForge`.
const LONG_MAX: u64 = i64::MAX as u64;

/// The handler that a [`DelegatingEnergyHandler`] forwards to, read at each call.
pub type EnergySupplier = Box<dyn Fn() -> Arc<dyn EnergyHandler> + Send + Sync>;

/// `DelegatingEnergyHandler`: forwards every call to another handler, which a supplier returns at
/// each call.
pub struct DelegatingEnergyHandler {
    delegate: EnergySupplier,
}

impl DelegatingEnergyHandler {
    /// A handler that forwards to `handler`.
    #[must_use]
    pub fn new(handler: Arc<dyn EnergyHandler>) -> Self {
        Self::from_supplier(move || handler.clone())
    }

    /// A handler that forwards to the handler that `supplier` returns.
    #[must_use]
    pub fn from_supplier(
        supplier: impl Fn() -> Arc<dyn EnergyHandler> + Send + Sync + 'static,
    ) -> Self {
        Self {
            delegate: Box::new(supplier),
        }
    }

    /// `getDelegate`.
    #[must_use]
    pub fn delegate(&self) -> Arc<dyn EnergyHandler> {
        (self.delegate)()
    }
}

impl EnergyHandler for DelegatingEnergyHandler {
    fn get_amount_as_long(&self) -> u64 {
        self.delegate().get_amount_as_long()
    }

    fn get_capacity_as_long(&self) -> u64 {
        self.delegate().get_capacity_as_long()
    }

    fn insert(&self, amount: u32, transaction: &mut TransactionContext) -> u32 {
        self.delegate().insert(amount, transaction)
    }

    fn extract(&self, amount: u32, transaction: &mut TransactionContext) -> u32 {
        self.delegate().extract(amount, transaction)
    }
}

/// `EmptyEnergyHandler`: no energy and no capacity.
#[derive(Clone, Copy, Debug, Default)]
pub struct EmptyEnergyHandler;

impl EnergyHandler for EmptyEnergyHandler {
    fn get_amount_as_long(&self) -> u64 {
        0
    }

    fn get_capacity_as_long(&self) -> u64 {
        0
    }

    fn insert(&self, _amount: u32, _transaction: &mut TransactionContext) -> u32 {
        0
    }

    fn extract(&self, _amount: u32, _transaction: &mut TransactionContext) -> u32 {
        0
    }
}

/// `InfiniteEnergyHandler`: an endless source. It gives any amount and takes none.
#[derive(Clone, Copy, Debug, Default)]
pub struct InfiniteEnergyHandler;

impl EnergyHandler for InfiniteEnergyHandler {
    fn get_amount_as_long(&self) -> u64 {
        LONG_MAX
    }

    fn get_capacity_as_long(&self) -> u64 {
        LONG_MAX
    }

    fn insert(&self, _amount: u32, _transaction: &mut TransactionContext) -> u32 {
        0
    }

    fn extract(&self, amount: u32, _transaction: &mut TransactionContext) -> u32 {
        amount
    }
}

/// `VoidingEnergyHandler`: an endless sink. It takes any amount and gives none.
#[derive(Clone, Copy, Debug, Default)]
pub struct VoidingEnergyHandler;

impl EnergyHandler for VoidingEnergyHandler {
    fn get_amount_as_long(&self) -> u64 {
        0
    }

    fn get_capacity_as_long(&self) -> u64 {
        LONG_MAX
    }

    fn insert(&self, amount: u32, _transaction: &mut TransactionContext) -> u32 {
        amount
    }

    fn extract(&self, _amount: u32, _transaction: &mut TransactionContext) -> u32 {
        0
    }
}

/// `LimitingEnergyHandler`: forwards to another handler and moves at most `max_insert` in and
/// `max_extract` out per call.
pub struct LimitingEnergyHandler {
    delegate: DelegatingEnergyHandler,
    max_insert: u32,
    max_extract: u32,
}

impl LimitingEnergyHandler {
    /// A handler over `handler` with the limits of one call.
    #[must_use]
    pub fn new(handler: Arc<dyn EnergyHandler>, max_insert: u32, max_extract: u32) -> Self {
        Self {
            delegate: DelegatingEnergyHandler::new(handler),
            max_insert,
            max_extract,
        }
    }

    /// Like [`new`](Self::new) for a delegate that a supplier returns.
    #[must_use]
    pub fn from_supplier(
        supplier: impl Fn() -> Arc<dyn EnergyHandler> + Send + Sync + 'static,
        max_insert: u32,
        max_extract: u32,
    ) -> Self {
        Self {
            delegate: DelegatingEnergyHandler::from_supplier(supplier),
            max_insert,
            max_extract,
        }
    }
}

impl EnergyHandler for LimitingEnergyHandler {
    fn get_amount_as_long(&self) -> u64 {
        self.delegate.get_amount_as_long()
    }

    fn get_capacity_as_long(&self) -> u64 {
        self.delegate.get_capacity_as_long()
    }

    fn insert(&self, amount: u32, transaction: &mut TransactionContext) -> u32 {
        match amount.min(self.max_insert) {
            0 => 0,
            limited => self.delegate.insert(limited, transaction),
        }
    }

    fn extract(&self, amount: u32, transaction: &mut TransactionContext) -> u32 {
        match amount.min(self.max_extract) {
            0 => 0,
            limited => self.delegate.extract(limited, transaction),
        }
    }
}

/// `EnergyHandlerUtil.isFull`.
#[must_use]
pub fn is_full(handler: &dyn EnergyHandler) -> bool {
    handler.get_amount_as_long() >= handler.get_capacity_as_long()
}

/// `EnergyHandlerUtil.getRedstoneSignalFromEnergyHandler`: 0 for no energy, otherwise 1 to 15 by
/// the filled part of the capacity.
#[must_use]
pub fn get_redstone_signal_from_energy_handler(handler: &dyn EnergyHandler) -> u8 {
    let amount = handler.get_amount_as_long();
    let capacity = handler.get_capacity_as_long();
    if amount == 0 || capacity == 0 {
        return 0;
    }
    redstone_signal((amount as f32 / capacity as f32).min(1.0))
}

/// `EnergyHandlerUtil.move`: moves up to `amount` of energy from `from` to `to`.
///
/// It runs in a transaction nested in `transaction` (a root without one) and returns the moved
/// amount. It moves nothing when `to` takes more than `from` gives.
///
/// # Errors
///
/// [`TransactionError::RootAlreadyOpen`] without `transaction` while this thread has an open
/// transaction.
pub fn move_energy(
    from: Option<&dyn EnergyHandler>,
    to: Option<&dyn EnergyHandler>,
    amount: u32,
    transaction: Option<&mut TransactionContext>,
) -> Result<u32, TransactionError> {
    let (Some(from), Some(to)) = (from, to) else {
        return Ok(0);
    };
    if amount == 0 {
        return Ok(0);
    }
    let mut moving = Transaction::open(transaction)?;
    let max_extracted = {
        let mut simulated = Transaction::open(Some(&mut moving))?;
        from.extract(amount, &mut simulated)
    };
    if max_extracted == 0 {
        return Ok(0);
    }
    let inserted = to.insert(max_extracted, &mut moving);
    if inserted != from.extract(inserted, &mut moving) {
        return Ok(0);
    }
    moving.commit();
    Ok(inserted)
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::unwrap_used,
        reason = "a test fails on the first missing value"
    )]

    use super::*;
    use crate::transfer::SimpleEnergyHandler;

    /// A store of 1000 that holds `amount`.
    fn store(amount: u64) -> Arc<SimpleEnergyHandler> {
        let store = Arc::new(SimpleEnergyHandler::new(1000, 1000, 1000));
        store.set(amount);
        store
    }

    #[test]
    fn a_delegating_energy_handler_forwards_to_its_delegate() {
        let inner = store(100);
        let delegating = DelegatingEnergyHandler::new(inner.clone());
        let mut tx = Transaction::open_root().unwrap();
        assert_eq!(delegating.insert(50, &mut tx), 50);
        assert_eq!(delegating.extract(20, &mut tx), 20);
        tx.commit();
        assert_eq!(inner.get_amount_as_long(), 130);
        assert_eq!(delegating.get_amount_as_long(), 130);
        assert_eq!(delegating.get_capacity_as_long(), 1000);
    }

    #[test]
    fn a_delegating_energy_handler_follows_its_supplier() {
        let (first, second) = (store(1), store(2));
        let current = Arc::new(std::sync::Mutex::new(first));
        let source = current.clone();
        let delegating =
            DelegatingEnergyHandler::from_supplier(move || -> Arc<dyn EnergyHandler> {
                source.lock().unwrap().clone()
            });
        assert_eq!(delegating.get_amount_as_long(), 1);
        *current.lock().unwrap() = second;
        assert_eq!(delegating.get_amount_as_long(), 2);
    }

    #[test]
    fn an_empty_energy_handler_holds_and_moves_nothing() {
        let mut tx = Transaction::open_root().unwrap();
        assert_eq!(EmptyEnergyHandler.get_amount_as_long(), 0);
        assert_eq!(EmptyEnergyHandler.get_capacity_as_long(), 0);
        assert_eq!(EmptyEnergyHandler.insert(10, &mut tx), 0);
        assert_eq!(EmptyEnergyHandler.extract(10, &mut tx), 0);
    }

    #[test]
    fn an_infinite_energy_handler_gives_and_takes_nothing_in() {
        let mut tx = Transaction::open_root().unwrap();
        assert_eq!(InfiniteEnergyHandler.extract(u32::MAX, &mut tx), u32::MAX);
        assert_eq!(InfiniteEnergyHandler.insert(10, &mut tx), 0);
        assert_eq!(InfiniteEnergyHandler.get_amount_as_long(), LONG_MAX);
        assert_eq!(InfiniteEnergyHandler.get_capacity_as_long(), LONG_MAX);
    }

    #[test]
    fn a_voiding_energy_handler_takes_everything_and_gives_nothing() {
        let mut tx = Transaction::open_root().unwrap();
        assert_eq!(VoidingEnergyHandler.insert(u32::MAX, &mut tx), u32::MAX);
        assert_eq!(VoidingEnergyHandler.extract(10, &mut tx), 0);
        assert_eq!(VoidingEnergyHandler.get_amount_as_long(), 0);
        assert_eq!(VoidingEnergyHandler.get_capacity_as_long(), LONG_MAX);
    }

    #[test]
    fn a_limiting_energy_handler_caps_each_call() {
        let inner = store(500);
        let limiting = LimitingEnergyHandler::new(inner.clone(), 30, 20);
        let mut tx = Transaction::open_root().unwrap();
        assert_eq!(limiting.insert(100, &mut tx), 30);
        assert_eq!(limiting.extract(100, &mut tx), 20);
        assert_eq!(limiting.insert(10, &mut tx), 10);
        tx.commit();
        assert_eq!(inner.get_amount_as_long(), 520);
        assert_eq!(limiting.get_capacity_as_long(), 1000);
    }

    #[test]
    fn a_limiting_energy_handler_with_a_limit_of_zero_moves_nothing() {
        let limiting = LimitingEnergyHandler::new(store(500), 0, 0);
        let mut tx = Transaction::open_root().unwrap();
        assert_eq!(limiting.insert(10, &mut tx), 0);
        assert_eq!(limiting.extract(10, &mut tx), 0);
    }

    #[test]
    fn is_full_compares_the_amount_with_the_capacity() {
        assert!(!is_full(store(999).as_ref()));
        assert!(is_full(store(1000).as_ref()));
        assert!(is_full(&EmptyEnergyHandler));
    }

    #[test]
    fn the_redstone_signal_of_an_energy_handler_goes_from_none_to_fifteen() {
        assert_eq!(
            get_redstone_signal_from_energy_handler(store(0).as_ref()),
            0
        );
        assert_eq!(
            get_redstone_signal_from_energy_handler(store(1).as_ref()),
            1
        );
        assert_eq!(
            get_redstone_signal_from_energy_handler(store(500).as_ref()),
            8
        );
        assert_eq!(
            get_redstone_signal_from_energy_handler(store(1000).as_ref()),
            15
        );
        assert_eq!(
            get_redstone_signal_from_energy_handler(&EmptyEnergyHandler),
            0
        );
        assert_eq!(
            get_redstone_signal_from_energy_handler(&InfiniteEnergyHandler),
            15
        );
    }

    #[test]
    fn move_energy_moves_what_both_sides_allow() {
        let (from, to) = (store(300), store(900));
        let moved = move_energy(Some(from.as_ref()), Some(to.as_ref()), 500, None).unwrap();
        assert_eq!(moved, 100);
        assert_eq!(from.get_amount_as_long(), 200);
        assert_eq!(to.get_amount_as_long(), 1000);
    }

    #[test]
    fn move_energy_rolls_back_inside_the_transaction_of_the_caller() {
        let (from, to) = (store(300), store(0));
        let mut tx = Transaction::open_root().unwrap();
        assert_eq!(
            move_energy(Some(from.as_ref()), Some(to.as_ref()), 50, Some(&mut tx)).unwrap(),
            50
        );
        drop(tx);
        assert_eq!(from.get_amount_as_long(), 300);
        assert_eq!(to.get_amount_as_long(), 0);
    }

    #[test]
    fn move_energy_without_a_handler_or_an_amount_moves_nothing() {
        let from = store(300);
        assert_eq!(move_energy(Some(from.as_ref()), None, 10, None).unwrap(), 0);
        assert_eq!(move_energy(None, Some(from.as_ref()), 10, None).unwrap(), 0);
        assert_eq!(
            move_energy(Some(from.as_ref()), Some(from.as_ref()), 0, None).unwrap(),
            0
        );
    }

    #[test]
    fn move_energy_from_an_infinite_handler_fills_the_target() {
        let to = store(0);
        let moved =
            move_energy(Some(&InfiniteEnergyHandler), Some(to.as_ref()), 5000, None).unwrap();
        assert_eq!(moved, 1000);
        assert_eq!(to.get_amount_as_long(), 1000);
    }
}
