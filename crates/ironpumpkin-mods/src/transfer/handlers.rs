//! The resource handler wrappers of `NeoForge`: delegating, empty, infinite, ranged and voiding.
//!
//! An index out of range reads as empty and moves nothing, where `NeoForge` throws
//! `IndexOutOfBoundsException`.

use std::{fmt, sync::Arc};

use super::{Resource, ResourceHandler, TransactionContext};

/// The largest amount of a handler, `Long.MAX_VALUE` in `NeoForge`.
const LONG_MAX: u64 = i64::MAX as u64;

/// A handler that a constructor refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandlerError {
    /// The infinite resource is empty.
    EmptyResource,
    /// A range with `start >= end`, or with an `end` after the last index of the delegate.
    InvalidRange {
        start: usize,
        end: usize,
        size: usize,
    },
}

impl fmt::Display for HandlerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyResource => write!(f, "the resource is empty"),
            Self::InvalidRange { start, end, size } => write!(
                f,
                "invalid range: start={start}, end={end}, size of the handler={size}"
            ),
        }
    }
}

impl std::error::Error for HandlerError {}

/// The handler that a [`DelegatingResourceHandler`] forwards to, read at each call.
pub type HandlerSupplier<T> = Box<dyn Fn() -> Arc<dyn ResourceHandler<T>> + Send + Sync>;

/// `DelegatingResourceHandler<T>`: forwards every call to another handler.
///
/// A supplier returns the handler at each call. A wrapper of a block entity uses the supplier to follow a handler that
/// the block entity replaces.
pub struct DelegatingResourceHandler<T: Resource> {
    delegate: HandlerSupplier<T>,
}

impl<T: Resource> DelegatingResourceHandler<T> {
    /// A handler that forwards to `handler`.
    #[must_use]
    pub fn new(handler: Arc<dyn ResourceHandler<T>>) -> Self {
        Self::from_supplier(move || handler.clone())
    }

    /// A handler that forwards to the handler that `supplier` returns.
    #[must_use]
    pub fn from_supplier(
        supplier: impl Fn() -> Arc<dyn ResourceHandler<T>> + Send + Sync + 'static,
    ) -> Self {
        Self {
            delegate: Box::new(supplier),
        }
    }

    /// `getDelegate`.
    #[must_use]
    pub fn delegate(&self) -> Arc<dyn ResourceHandler<T>> {
        (self.delegate)()
    }

    fn in_range(&self, index: usize) -> bool {
        index < self.size()
    }
}

impl<T: Resource> ResourceHandler<T> for DelegatingResourceHandler<T> {
    fn size(&self) -> usize {
        self.delegate().size()
    }

    fn get_resource(&self, index: usize) -> T {
        self.delegate().get_resource(index)
    }

    fn get_amount_as_long(&self, index: usize) -> u64 {
        self.delegate().get_amount_as_long(index)
    }

    fn get_capacity_as_long(&self, index: usize, resource: &T) -> u64 {
        self.delegate().get_capacity_as_long(index, resource)
    }

    fn is_valid(&self, index: usize, resource: &T) -> bool {
        resource.is_empty() || self.delegate().is_valid(index, resource)
    }

    fn insert_at(
        &self,
        index: usize,
        resource: &T,
        amount: u32,
        transaction: &mut TransactionContext,
    ) -> u32 {
        if !self.in_range(index) {
            return 0;
        }
        self.delegate()
            .insert_at(index, resource, amount, transaction)
    }

    fn extract_at(
        &self,
        index: usize,
        resource: &T,
        amount: u32,
        transaction: &mut TransactionContext,
    ) -> u32 {
        if !self.in_range(index) {
            return 0;
        }
        self.delegate()
            .extract_at(index, resource, amount, transaction)
    }

    fn insert(&self, resource: &T, amount: u32, transaction: &mut TransactionContext) -> u32 {
        self.delegate().insert(resource, amount, transaction)
    }

    fn extract(&self, resource: &T, amount: u32, transaction: &mut TransactionContext) -> u32 {
        self.delegate().extract(resource, amount, transaction)
    }
}

/// `EmptyResourceHandler<T>`: a handler with no index.
pub struct EmptyResourceHandler<T: Resource>(std::marker::PhantomData<fn() -> T>);

impl<T: Resource> EmptyResourceHandler<T> {
    /// `instance`.
    #[must_use]
    pub const fn new() -> Self {
        Self(std::marker::PhantomData)
    }
}

impl<T: Resource> Default for EmptyResourceHandler<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Resource> ResourceHandler<T> for EmptyResourceHandler<T> {
    fn size(&self) -> usize {
        0
    }

    fn get_resource(&self, _index: usize) -> T {
        T::empty()
    }

    fn get_amount_as_long(&self, _index: usize) -> u64 {
        0
    }

    fn get_capacity_as_long(&self, _index: usize, _resource: &T) -> u64 {
        0
    }

    fn is_valid(&self, _index: usize, _resource: &T) -> bool {
        false
    }

    fn insert_at(
        &self,
        _index: usize,
        _resource: &T,
        _amount: u32,
        _transaction: &mut TransactionContext,
    ) -> u32 {
        0
    }

    fn extract_at(
        &self,
        _index: usize,
        _resource: &T,
        _amount: u32,
        _transaction: &mut TransactionContext,
    ) -> u32 {
        0
    }
}

/// `InfiniteResourceHandler<T>`: one index that holds an endless supply of one resource. It
/// accepts and gives that resource in any amount and changes nothing.
pub struct InfiniteResourceHandler<T: Resource> {
    resource: T,
}

impl<T: Resource> InfiniteResourceHandler<T> {
    /// A handler of `resource`.
    ///
    /// # Errors
    ///
    /// [`HandlerError::EmptyResource`] when `resource` is empty.
    pub fn new(resource: T) -> Result<Self, HandlerError> {
        if resource.is_empty() {
            return Err(HandlerError::EmptyResource);
        }
        Ok(Self { resource })
    }
}

impl<T: Resource> ResourceHandler<T> for InfiniteResourceHandler<T> {
    fn size(&self) -> usize {
        1
    }

    fn get_resource(&self, index: usize) -> T {
        if index == 0 {
            self.resource.clone()
        } else {
            T::empty()
        }
    }

    fn get_amount_as_long(&self, index: usize) -> u64 {
        if index == 0 { LONG_MAX } else { 0 }
    }

    fn get_capacity_as_long(&self, index: usize, _resource: &T) -> u64 {
        if index == 0 { LONG_MAX } else { 0 }
    }

    fn is_valid(&self, index: usize, resource: &T) -> bool {
        index == 0 && *resource == self.resource
    }

    fn insert_at(
        &self,
        index: usize,
        resource: &T,
        amount: u32,
        _transaction: &mut TransactionContext,
    ) -> u32 {
        if index == 0 && !resource.is_empty() && *resource == self.resource {
            amount
        } else {
            0
        }
    }

    fn extract_at(
        &self,
        index: usize,
        resource: &T,
        amount: u32,
        transaction: &mut TransactionContext,
    ) -> u32 {
        self.insert_at(index, resource, amount, transaction)
    }
}

/// `RangedResourceHandler<T>`: the indices `start..end` of another handler, numbered from 0.
pub struct RangedResourceHandler<T: Resource> {
    delegate: DelegatingResourceHandler<T>,
    start: usize,
    end: usize,
}

impl<T: Resource> RangedResourceHandler<T> {
    /// The indices `start..end` of `delegate`.
    ///
    /// # Errors
    ///
    /// [`HandlerError::InvalidRange`] when `start >= end` or `end` is after the last index.
    pub fn of(
        delegate: Arc<dyn ResourceHandler<T>>,
        start: usize,
        end: usize,
    ) -> Result<Self, HandlerError> {
        Self::of_supplier(move || delegate.clone(), start, end)
    }

    /// Like [`of`](Self::of) for a delegate that a supplier returns. The range is checked against
    /// the first handler that the supplier returns.
    ///
    /// # Errors
    ///
    /// [`HandlerError::InvalidRange`] as for [`of`](Self::of).
    pub fn of_supplier(
        supplier: impl Fn() -> Arc<dyn ResourceHandler<T>> + Send + Sync + 'static,
        start: usize,
        end: usize,
    ) -> Result<Self, HandlerError> {
        let delegate = DelegatingResourceHandler::from_supplier(supplier);
        let size = delegate.size();
        if start >= end || end > size {
            return Err(HandlerError::InvalidRange { start, end, size });
        }
        Ok(Self {
            delegate,
            start,
            end,
        })
    }

    /// `ofSingleIndex`.
    ///
    /// # Errors
    ///
    /// [`HandlerError::InvalidRange`] when `index` is not an index of `delegate`.
    pub fn of_single_index(
        delegate: Arc<dyn ResourceHandler<T>>,
        index: usize,
    ) -> Result<Self, HandlerError> {
        Self::of_single_index_supplier(move || delegate.clone(), index)
    }

    /// `ofSingleIndex` for a delegate that a supplier returns, like
    /// [`of_supplier`](Self::of_supplier).
    ///
    /// # Errors
    ///
    /// [`HandlerError::InvalidRange`] when `index` is not an index of the delegate.
    pub fn of_single_index_supplier(
        supplier: impl Fn() -> Arc<dyn ResourceHandler<T>> + Send + Sync + 'static,
        index: usize,
    ) -> Result<Self, HandlerError> {
        // An index of `usize::MAX` has no end: the range is invalid, not an overflow.
        let end = index
            .checked_add(1)
            .ok_or_else(|| HandlerError::InvalidRange {
                start: index,
                end: index,
                size: supplier().size(),
            })?;
        Self::of_supplier(supplier, index, end)
    }

    fn convert(&self, index: usize) -> Option<usize> {
        (index < self.end - self.start).then_some(index + self.start)
    }
}

impl<T: Resource> ResourceHandler<T> for RangedResourceHandler<T> {
    fn size(&self) -> usize {
        self.end - self.start
    }

    fn get_resource(&self, index: usize) -> T {
        self.convert(index)
            .map_or_else(T::empty, |index| self.delegate.get_resource(index))
    }

    fn get_amount_as_long(&self, index: usize) -> u64 {
        self.convert(index)
            .map_or(0, |index| self.delegate.get_amount_as_long(index))
    }

    fn get_capacity_as_long(&self, index: usize, resource: &T) -> u64 {
        self.convert(index).map_or(0, |index| {
            self.delegate.get_capacity_as_long(index, resource)
        })
    }

    fn is_valid(&self, index: usize, resource: &T) -> bool {
        self.convert(index)
            .is_some_and(|index| self.delegate.is_valid(index, resource))
    }

    fn insert_at(
        &self,
        index: usize,
        resource: &T,
        amount: u32,
        transaction: &mut TransactionContext,
    ) -> u32 {
        self.convert(index).map_or(0, |index| {
            self.delegate
                .insert_at(index, resource, amount, transaction)
        })
    }

    fn extract_at(
        &self,
        index: usize,
        resource: &T,
        amount: u32,
        transaction: &mut TransactionContext,
    ) -> u32 {
        self.convert(index).map_or(0, |index| {
            self.delegate
                .extract_at(index, resource, amount, transaction)
        })
    }
}

/// `VoidingResourceHandler<T>`: one index that takes any amount of any resource and keeps
/// nothing, and gives nothing.
pub struct VoidingResourceHandler<T: Resource>(std::marker::PhantomData<fn() -> T>);

impl<T: Resource> VoidingResourceHandler<T> {
    #[must_use]
    pub const fn new() -> Self {
        Self(std::marker::PhantomData)
    }
}

impl<T: Resource> Default for VoidingResourceHandler<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Resource> ResourceHandler<T> for VoidingResourceHandler<T> {
    fn size(&self) -> usize {
        1
    }

    fn get_resource(&self, _index: usize) -> T {
        T::empty()
    }

    fn get_amount_as_long(&self, _index: usize) -> u64 {
        0
    }

    fn get_capacity_as_long(&self, index: usize, _resource: &T) -> u64 {
        if index == 0 { LONG_MAX } else { 0 }
    }

    fn is_valid(&self, index: usize, _resource: &T) -> bool {
        index == 0
    }

    fn insert_at(
        &self,
        index: usize,
        resource: &T,
        amount: u32,
        _transaction: &mut TransactionContext,
    ) -> u32 {
        if index == 0 && !resource.is_empty() {
            amount
        } else {
            0
        }
    }

    fn extract_at(
        &self,
        _index: usize,
        _resource: &T,
        _amount: u32,
        _transaction: &mut TransactionContext,
    ) -> u32 {
        0
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::unwrap_used,
        reason = "a test fails on the first missing value"
    )]

    use super::*;
    use crate::transfer::{FluidResource, ItemResource, ItemStacksResourceHandler, Transaction};
    use pumpkin_data::{fluid::Fluid, item::Item};

    fn dirt() -> ItemResource {
        ItemResource::of_item(&Item::DIRT)
    }

    fn stone() -> ItemResource {
        ItemResource::of_item(&Item::STONE)
    }

    /// Three indices that hold up to 64.
    fn three_slots() -> Arc<ItemStacksResourceHandler> {
        Arc::new(ItemStacksResourceHandler::new(3, 64))
    }

    #[test]
    fn a_delegating_handler_forwards_to_its_delegate() {
        let inner = three_slots();
        let delegating = DelegatingResourceHandler::new(inner.clone());
        let mut tx = Transaction::open_root().unwrap();
        assert_eq!(delegating.insert(&dirt(), 70, &mut tx), 70);
        tx.commit();
        assert_eq!(delegating.size(), 3);
        assert_eq!(inner.get_amount_as_long(0), 64);
        assert_eq!(delegating.get_amount_as_long(1), 6);
        assert_eq!(delegating.get_resource(1), dirt());
        assert_eq!(delegating.get_capacity_as_long(2, &dirt()), 64);
        assert!(delegating.is_valid(0, &dirt()));
        assert!(delegating.is_valid(0, &ItemResource::empty()));
        let mut tx = Transaction::open_root().unwrap();
        assert_eq!(delegating.extract_at(1, &dirt(), 4, &mut tx), 4);
        assert_eq!(delegating.insert_at(7, &dirt(), 4, &mut tx), 0);
        drop(tx);
        assert_eq!(inner.get_amount_as_long(1), 6);
    }

    #[test]
    fn a_delegating_handler_follows_its_supplier() {
        let first = three_slots();
        let second = three_slots();
        let current = Arc::new(std::sync::Mutex::new(first.clone()));
        let source = current.clone();
        let delegating = DelegatingResourceHandler::from_supplier(
            move || -> Arc<dyn ResourceHandler<ItemResource>> { source.lock().unwrap().clone() },
        );
        let mut tx = Transaction::open_root().unwrap();
        assert_eq!(delegating.insert(&dirt(), 5, &mut tx), 5);
        tx.commit();
        *current.lock().unwrap() = second.clone();
        let mut tx = Transaction::open_root().unwrap();
        assert_eq!(delegating.insert(&stone(), 3, &mut tx), 3);
        tx.commit();
        assert_eq!(first.get_amount_as_long(0), 5);
        assert_eq!(second.get_resource(0), stone());
    }

    #[test]
    fn an_empty_handler_has_no_index_and_moves_nothing() {
        let empty = EmptyResourceHandler::<ItemResource>::new();
        let mut tx = Transaction::open_root().unwrap();
        assert_eq!(empty.size(), 0);
        assert_eq!(empty.insert(&dirt(), 10, &mut tx), 0);
        assert_eq!(empty.extract(&dirt(), 10, &mut tx), 0);
        assert_eq!(empty.insert_at(0, &dirt(), 10, &mut tx), 0);
        assert!(empty.get_resource(0).is_empty());
        assert_eq!(empty.get_amount_as_long(0), 0);
        assert_eq!(empty.get_capacity_as_long(0, &dirt()), 0);
        assert!(!empty.is_valid(0, &dirt()));
    }

    #[test]
    fn an_infinite_handler_gives_and_takes_its_resource_only() {
        let infinite = InfiniteResourceHandler::new(dirt()).unwrap();
        let mut tx = Transaction::open_root().unwrap();
        assert_eq!(infinite.size(), 1);
        assert_eq!(infinite.extract(&dirt(), 5000, &mut tx), 5000);
        assert_eq!(infinite.insert(&dirt(), 5000, &mut tx), 5000);
        assert_eq!(infinite.extract(&stone(), 5, &mut tx), 0);
        assert_eq!(infinite.insert(&stone(), 5, &mut tx), 0);
        assert_eq!(infinite.get_resource(0), dirt());
        assert_eq!(infinite.get_amount_as_long(0), LONG_MAX);
        assert_eq!(infinite.get_capacity_as_long(0, &dirt()), LONG_MAX);
        assert!(infinite.is_valid(0, &dirt()));
        assert!(!infinite.is_valid(0, &stone()));
        assert!(!infinite.is_valid(1, &dirt()));
    }

    #[test]
    fn an_infinite_handler_refuses_an_empty_resource() {
        assert_eq!(
            InfiniteResourceHandler::new(FluidResource::of(&Fluid::EMPTY)).err(),
            Some(HandlerError::EmptyResource)
        );
    }

    #[test]
    fn a_ranged_handler_shows_the_range_from_zero() {
        let inner = three_slots();
        let mut tx = Transaction::open_root().unwrap();
        inner.insert_at(1, &dirt(), 10, &mut tx);
        inner.insert_at(2, &stone(), 20, &mut tx);
        tx.commit();
        let ranged = RangedResourceHandler::of(inner, 1, 3).unwrap();
        assert_eq!(ranged.size(), 2);
        assert_eq!(ranged.get_resource(0), dirt());
        assert_eq!(ranged.get_amount_as_long(1), 20);
        assert!(ranged.get_resource(2).is_empty());
        assert!(!ranged.is_valid(2, &dirt()));
    }

    #[test]
    fn a_ranged_handler_inserts_and_extracts_inside_its_range_only() {
        let inner = three_slots();
        let ranged = RangedResourceHandler::of(inner.clone(), 1, 2).unwrap();
        let mut tx = Transaction::open_root().unwrap();
        // The range holds 64: the other indices stay empty.
        assert_eq!(ranged.insert(&dirt(), 100, &mut tx), 64);
        assert_eq!(ranged.insert_at(1, &dirt(), 1, &mut tx), 0);
        tx.commit();
        assert_eq!(inner.get_amount_as_long(0), 0);
        assert_eq!(inner.get_amount_as_long(1), 64);
        assert_eq!(inner.get_amount_as_long(2), 0);
        let mut tx = Transaction::open_root().unwrap();
        assert_eq!(ranged.extract(&dirt(), 100, &mut tx), 64);
    }

    #[test]
    fn a_single_index_handler_has_one_index() {
        let inner = three_slots();
        let single = RangedResourceHandler::of_single_index(inner.clone(), 2).unwrap();
        assert_eq!(single.size(), 1);
        let mut tx = Transaction::open_root().unwrap();
        assert_eq!(single.insert(&stone(), 3, &mut tx), 3);
        tx.commit();
        assert_eq!(inner.get_resource(2), stone());
    }

    #[test]
    fn a_single_index_handler_takes_a_supplier_and_refuses_the_largest_index() {
        let inner = three_slots();
        let supplied = inner.clone();
        let single =
            RangedResourceHandler::of_single_index_supplier(move || supplied.clone(), 1).unwrap();
        assert_eq!(single.size(), 1);
        let mut tx = Transaction::open_root().unwrap();
        assert_eq!(single.insert(&stone(), 2, &mut tx), 2);
        tx.commit();
        assert_eq!(inner.get_resource(1), stone());
        // `index + 1` overflows: an error, not a panic or a wrapped range.
        assert_eq!(
            RangedResourceHandler::of_single_index(inner, usize::MAX).err(),
            Some(HandlerError::InvalidRange {
                start: usize::MAX,
                end: usize::MAX,
                size: 3,
            })
        );
    }

    #[test]
    fn a_ranged_handler_refuses_a_range_outside_its_delegate() {
        let inner = three_slots();
        let error = |start, end| RangedResourceHandler::of(inner.clone(), start, end).err();
        let invalid = |start, end| {
            Some(HandlerError::InvalidRange {
                start,
                end,
                size: 3,
            })
        };
        assert_eq!(error(2, 2), invalid(2, 2));
        assert_eq!(error(2, 1), invalid(2, 1));
        assert_eq!(error(0, 4), invalid(0, 4));
        assert!(RangedResourceHandler::of_single_index(inner.clone(), 3).is_err());
        assert_eq!(error(0, 3), None);
    }

    #[test]
    fn a_voiding_handler_takes_everything_and_keeps_nothing() {
        let voiding = VoidingResourceHandler::<ItemResource>::new();
        let mut tx = Transaction::open_root().unwrap();
        assert_eq!(voiding.size(), 1);
        assert_eq!(voiding.insert(&dirt(), 1000, &mut tx), 1000);
        assert_eq!(voiding.insert(&stone(), 7, &mut tx), 7);
        assert_eq!(voiding.extract(&dirt(), 1000, &mut tx), 0);
        assert!(voiding.get_resource(0).is_empty());
        assert_eq!(voiding.get_amount_as_long(0), 0);
        assert_eq!(voiding.get_capacity_as_long(0, &dirt()), LONG_MAX);
        assert!(voiding.is_valid(0, &stone()));
    }
}
