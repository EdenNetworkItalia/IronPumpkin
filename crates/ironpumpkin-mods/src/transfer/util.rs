//! The functions of `ResourceHandlerUtil`.
//!
//! A function with a `transaction` parameter runs in a transaction nested in `transaction`, or in
//! a root transaction without one. A `null` handler of `NeoForge` is `None`.

use super::{
    Resource, ResourceHandler, ResourceStack, Transaction, TransactionContext, TransactionError,
};

/// The signal of a full container, `Redstone.SIGNAL_MAX`.
const SIGNAL_MAX: i32 = 15;

/// `Mth.lerpDiscrete(fill, SIGNAL_NONE, SIGNAL_MAX)`: 0 for no fill, otherwise 1 to 15.
pub(super) fn redstone_signal(fill: f32) -> u8 {
    let signal = (fill * (SIGNAL_MAX - 1) as f32).floor() as i32 + i32::from(fill > 0.0);
    u8::try_from(signal.clamp(0, SIGNAL_MAX)).unwrap_or(0)
}

/// `ResourceHandlerUtil.isEmpty(Resource, int)`: an empty resource or an amount of 0.
#[must_use]
pub fn is_empty_stack<T: Resource>(resource: &T, amount: u32) -> bool {
    amount == 0 || resource.is_empty()
}

/// `ResourceHandlerUtil.isEmpty(ResourceHandler)`: whether every index holds nothing. A handler
/// with no index is empty.
#[must_use]
pub fn is_empty<T: Resource>(handler: &dyn ResourceHandler<T>) -> bool {
    (0..handler.size()).all(|index| handler.get_amount_as_long(index) == 0)
}

/// `ResourceHandlerUtil.isValid`: whether `resource` is valid at any index. An empty `resource` is
/// valid at none.
#[must_use]
pub fn is_valid<T: Resource>(handler: &dyn ResourceHandler<T>, resource: &T) -> bool {
    !resource.is_empty() && (0..handler.size()).any(|index| handler.is_valid(index, resource))
}

/// `ResourceHandlerUtil.getRedstoneSignalFromResourceHandler`: 0 for a handler with no content,
/// otherwise 1 to 15 by the mean fill of the indices that hold something.
#[must_use]
pub fn get_redstone_signal_from_resource_handler<T: Resource>(
    handler: &dyn ResourceHandler<T>,
) -> u8 {
    let mut proportion = 0.0f32;
    let mut samples = 0u32;
    for index in 0..handler.size() {
        let fill = handler.get_amount_as_long(index);
        if fill == 0 {
            continue;
        }
        let capacity = handler.get_capacity_as_long(index, &handler.get_resource(index));
        if capacity > 0 {
            proportion += (fill as f32 / capacity as f32).min(1.0);
            samples += 1;
        }
    }
    if samples == 0 {
        return 0;
    }
    redstone_signal(proportion / samples as f32)
}

/// `ResourceHandlerUtil.indexOf`: the first index that holds `resource`.
#[must_use]
pub fn index_of<T: Resource>(handler: &dyn ResourceHandler<T>, resource: &T) -> Option<usize> {
    if resource.is_empty() {
        return None;
    }
    (0..handler.size()).find(|index| handler.get_resource(*index) == *resource)
}

/// `ResourceHandlerUtil.contains`.
#[must_use]
pub fn contains<T: Resource>(handler: &dyn ResourceHandler<T>, resource: &T) -> bool {
    index_of(handler, resource).is_some()
}

/// `ResourceHandlerUtil.insertStacking`: inserts up to `amount` of `resource`, into the indices
/// that hold something first and then into the empty ones, and commits. Returns the inserted
/// amount.
///
/// # Errors
///
/// [`TransactionError::RootAlreadyOpen`] without `transaction` while this thread has an open
/// transaction.
pub fn insert_stacking<T: Resource>(
    handler: Option<&dyn ResourceHandler<T>>,
    resource: &T,
    amount: u32,
    transaction: Option<&mut TransactionContext>,
) -> Result<u32, TransactionError> {
    let Some(handler) = handler else {
        return Ok(0);
    };
    if resource.is_empty() || amount == 0 {
        return Ok(0);
    }
    let mut stacking = Transaction::open(transaction)?;
    let mut inserted = 0;
    for fill_empty in [false, true] {
        for index in 0..handler.size() {
            if inserted == amount {
                break;
            }
            if handler.get_resource(index).is_empty() == fill_empty {
                inserted += handler.insert_at(index, resource, amount - inserted, &mut stacking);
            }
        }
    }
    stacking.commit();
    Ok(inserted)
}

/// `ResourceHandlerUtil.findExtractableResource`: the first resource that `filter` accepts and
/// the handler gives. It extracts in a nested transaction that it rolls back.
///
/// # Errors
///
/// [`TransactionError::RootAlreadyOpen`] without `transaction` while this thread has an open
/// transaction.
pub fn find_extractable_resource<T: Resource>(
    handler: &dyn ResourceHandler<T>,
    filter: impl Fn(&T) -> bool,
    transaction: Option<&mut TransactionContext>,
) -> Result<Option<T>, TransactionError> {
    let mut temporary = Transaction::open(transaction)?;
    for index in 0..handler.size() {
        let resource = handler.get_resource(index);
        if !resource.is_empty()
            && filter(&resource)
            && handler.extract_at(
                index,
                &resource,
                handler.get_amount_as_int(index),
                &mut temporary,
            ) > 0
        {
            return Ok(Some(resource));
        }
    }
    Ok(None)
}

/// `ResourceHandlerUtil.extractFirst`: extracts up to `amount` of the first resource that `filter`
/// accepts and the handler gives, and commits.
///
/// # Errors
///
/// [`TransactionError::RootAlreadyOpen`] without `transaction` while this thread has an open
/// transaction.
pub fn extract_first<T: Resource>(
    handler: Option<&dyn ResourceHandler<T>>,
    filter: impl Fn(&T) -> bool,
    amount: u32,
    mut transaction: Option<&mut TransactionContext>,
) -> Result<Option<ResourceStack<T>>, TransactionError> {
    let Some(handler) = handler else {
        return Ok(None);
    };
    if amount == 0 {
        return Ok(None);
    }
    let Some(resource) = find_extractable_resource(handler, filter, transaction.as_deref_mut())?
    else {
        return Ok(None);
    };
    let mut extracting = Transaction::open(transaction)?;
    let extracted = handler.extract(&resource, amount, &mut extracting);
    if extracted == 0 {
        return Ok(None);
    }
    extracting.commit();
    Ok(Some(ResourceStack {
        resource,
        amount: extracted,
    }))
}

/// Inserts `resource` as `move_resources` does: with the stacking order, or in the order of the
/// indices.
fn insert_moved<T: Resource>(
    to: &dyn ResourceHandler<T>,
    resource: &T,
    amount: u32,
    stacking: bool,
    transaction: &mut TransactionContext,
) -> Result<u32, TransactionError> {
    if stacking {
        insert_stacking(Some(to), resource, amount, Some(transaction))
    } else {
        Ok(to.insert(resource, amount, transaction))
    }
}

fn move_internal<T: Resource>(
    from: Option<&dyn ResourceHandler<T>>,
    to: Option<&dyn ResourceHandler<T>>,
    filter: impl Fn(&T) -> bool,
    amount: u32,
    stacking: bool,
    transaction: Option<&mut TransactionContext>,
) -> Result<u32, TransactionError> {
    let (Some(from), Some(to)) = (from, to) else {
        return Ok(0);
    };
    if amount == 0 {
        return Ok(0);
    }
    let mut moving = Transaction::open(transaction)?;
    let mut total = 0;
    for index in 0..from.size() {
        let resource = from.get_resource(index);
        if resource.is_empty() || !filter(&resource) {
            continue;
        }
        let max_extracted = {
            let mut simulated = Transaction::open(Some(&mut *moving))?;
            from.extract_at(index, &resource, amount - total, &mut simulated)
        };
        if max_extracted == 0 {
            continue;
        }
        let mut transfer = Transaction::open(Some(&mut *moving))?;
        let inserted = insert_moved(to, &resource, max_extracted, stacking, &mut transfer)?;
        // The target took less than the source simulated: a source that gives only the simulated
        // amount fails here, and the transfer rolls back.
        if inserted != from.extract_at(index, &resource, inserted, &mut transfer) {
            continue;
        }
        total += inserted;
        transfer.commit();
        if total >= amount {
            break;
        }
    }
    moving.commit();
    Ok(total)
}

/// `ResourceHandlerUtil.move`: moves up to `amount` of the resources that `filter` accepts.
///
/// The resources go from `from` to `to`, and the function returns the moved amount. `filter` never
/// sees an empty resource. The caller keeps the move by committing `transaction`.
///
/// # Errors
///
/// [`TransactionError::RootAlreadyOpen`] without `transaction` while this thread has an open
/// transaction.
pub fn move_resources<T: Resource>(
    from: Option<&dyn ResourceHandler<T>>,
    to: Option<&dyn ResourceHandler<T>>,
    filter: impl Fn(&T) -> bool,
    amount: u32,
    transaction: Option<&mut TransactionContext>,
) -> Result<u32, TransactionError> {
    move_internal(from, to, filter, amount, false, transaction)
}

/// `ResourceHandlerUtil.moveStacking`: like [`move_resources`], and [`insert_stacking`] inserts.
///
/// # Errors
///
/// As [`move_resources`].
pub fn move_stacking<T: Resource>(
    from: Option<&dyn ResourceHandler<T>>,
    to: Option<&dyn ResourceHandler<T>>,
    filter: impl Fn(&T) -> bool,
    amount: u32,
    transaction: Option<&mut TransactionContext>,
) -> Result<u32, TransactionError> {
    move_internal(from, to, filter, amount, true, transaction)
}

fn move_first_internal<T: Resource>(
    from: Option<&dyn ResourceHandler<T>>,
    to: Option<&dyn ResourceHandler<T>>,
    filter: impl Fn(&T) -> bool,
    amount: u32,
    stacking: bool,
    mut transaction: Option<&mut TransactionContext>,
) -> Result<Option<ResourceStack<T>>, TransactionError> {
    let (Some(from), Some(to)) = (from, to) else {
        return Ok(None);
    };
    if amount == 0 {
        return Ok(None);
    }
    let mut total = 0;
    let mut selected: Option<T> = None;
    for index in 0..from.size() {
        let resource = from.get_resource(index);
        // The first resource that the filter accepts, then only more of the same resource.
        let wanted = selected.as_ref().map_or_else(
            || !resource.is_empty() && filter(&resource),
            |selected| *selected == resource,
        );
        if !wanted {
            continue;
        }
        let extracted = {
            let mut simulated = Transaction::open(transaction.as_deref_mut())?;
            from.extract_at(index, &resource, amount - total, &mut simulated)
        };
        if extracted == 0 {
            continue;
        }
        let mut transfer = Transaction::open(transaction.as_deref_mut())?;
        let inserted = insert_moved(to, &resource, extracted, stacking, &mut transfer)?;
        if inserted == 0 || inserted != from.extract_at(index, &resource, inserted, &mut transfer) {
            continue;
        }
        total += inserted;
        transfer.commit();
        selected = Some(resource);
        if total >= amount {
            break;
        }
    }
    Ok(selected
        .filter(|_| total > 0)
        .map(|resource| ResourceStack {
            resource,
            amount: total,
        }))
}

/// `ResourceHandlerUtil.moveFirst`: moves up to `amount` of the first resource that `filter`
/// accepts and returns what moved.
///
/// # Errors
///
/// As [`move_resources`].
pub fn move_first<T: Resource>(
    from: Option<&dyn ResourceHandler<T>>,
    to: Option<&dyn ResourceHandler<T>>,
    filter: impl Fn(&T) -> bool,
    amount: u32,
    transaction: Option<&mut TransactionContext>,
) -> Result<Option<ResourceStack<T>>, TransactionError> {
    move_first_internal(from, to, filter, amount, false, transaction)
}

/// `ResourceHandlerUtil.moveFirstStacking`: like [`move_first`], and [`insert_stacking`] inserts.
///
/// # Errors
///
/// As [`move_resources`].
pub fn move_first_stacking<T: Resource>(
    from: Option<&dyn ResourceHandler<T>>,
    to: Option<&dyn ResourceHandler<T>>,
    filter: impl Fn(&T) -> bool,
    amount: u32,
    transaction: Option<&mut TransactionContext>,
) -> Result<Option<ResourceStack<T>>, TransactionError> {
    move_first_internal(from, to, filter, amount, true, transaction)
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::unwrap_used,
        reason = "a test fails on the first missing value"
    )]

    use super::*;
    use crate::transfer::{
        EmptyResourceHandler, ItemResource, ItemStacksResourceHandler, VoidingResourceHandler,
    };
    use pumpkin_data::item::Item;

    fn dirt() -> ItemResource {
        ItemResource::of_item(&Item::DIRT)
    }

    fn stone() -> ItemResource {
        ItemResource::of_item(&Item::STONE)
    }

    /// `size` indices that hold up to 64, with `content` committed at the indices.
    fn handler(size: usize, content: &[(usize, ItemResource, u32)]) -> ItemStacksResourceHandler {
        let handler = ItemStacksResourceHandler::new(size, 64);
        let mut tx = Transaction::open_root().unwrap();
        for (index, resource, amount) in content {
            assert_eq!(
                handler.insert_at(*index, resource, *amount, &mut tx),
                *amount
            );
        }
        tx.commit();
        handler
    }

    fn amounts(handler: &ItemStacksResourceHandler) -> Vec<u64> {
        (0..handler.size())
            .map(|index| handler.get_amount_as_long(index))
            .collect()
    }

    #[test]
    fn is_empty_stack_is_true_for_an_empty_resource_or_an_amount_of_zero() {
        assert!(is_empty_stack(&ItemResource::empty(), 5));
        assert!(is_empty_stack(&dirt(), 0));
        assert!(!is_empty_stack(&dirt(), 1));
    }

    #[test]
    fn is_empty_is_true_for_a_handler_with_no_amount() {
        assert!(is_empty(&handler(3, &[])));
        assert!(is_empty(&EmptyResourceHandler::<ItemResource>::new()));
        assert!(!is_empty(&handler(3, &[(2, dirt(), 1)])));
    }

    #[test]
    fn is_valid_looks_at_every_index() {
        let only_second =
            ItemStacksResourceHandler::new(2, 64).with_validator(|index, resource| {
                index == 1 && *resource == ItemResource::of_item(&Item::DIRT)
            });
        assert!(is_valid(&only_second, &dirt()));
        assert!(!is_valid(&only_second, &stone()));
        assert!(!is_valid(&only_second, &ItemResource::empty()));
    }

    #[test]
    fn the_redstone_signal_of_a_resource_handler_follows_the_mean_fill() {
        assert_eq!(
            get_redstone_signal_from_resource_handler(&handler(4, &[])),
            0
        );
        // One of four indices at 32 of 64: only the index with content counts.
        assert_eq!(
            get_redstone_signal_from_resource_handler(&handler(4, &[(1, dirt(), 32)])),
            8
        );
        assert_eq!(
            get_redstone_signal_from_resource_handler(&handler(
                2,
                &[(0, dirt(), 64), (1, dirt(), 64)]
            )),
            15
        );
        assert_eq!(
            get_redstone_signal_from_resource_handler(&handler(2, &[(0, dirt(), 1)])),
            1
        );
    }

    #[test]
    fn index_of_and_contains_find_the_first_index_of_a_resource() {
        let inner = handler(4, &[(1, stone(), 1), (3, dirt(), 1), (2, dirt(), 1)]);
        assert_eq!(index_of(&inner, &dirt()), Some(2));
        assert_eq!(index_of(&inner, &stone()), Some(1));
        assert_eq!(index_of(&inner, &ItemResource::of_item(&Item::SAND)), None);
        assert_eq!(index_of(&inner, &ItemResource::empty()), None);
        assert!(contains(&inner, &dirt()));
        assert!(!contains(&inner, &ItemResource::of_item(&Item::SAND)));
    }

    #[test]
    fn insert_stacking_fills_the_indices_with_content_before_the_empty_ones() {
        let inner = handler(3, &[(2, dirt(), 60)]);
        let inserted = insert_stacking(Some(&inner), &dirt(), 10, None).unwrap();
        assert_eq!(inserted, 10);
        assert_eq!(amounts(&inner), [6, 0, 64]);
    }

    #[test]
    fn insert_stacking_without_a_handler_or_an_amount_inserts_nothing() {
        let inner = handler(1, &[]);
        assert_eq!(
            insert_stacking::<ItemResource>(None, &dirt(), 1, None).unwrap(),
            0
        );
        assert_eq!(insert_stacking(Some(&inner), &dirt(), 0, None).unwrap(), 0);
        assert_eq!(
            insert_stacking(Some(&inner), &ItemResource::empty(), 1, None).unwrap(),
            0
        );
    }

    #[test]
    fn insert_stacking_in_a_transaction_of_the_caller_rolls_back_with_it() {
        let inner = handler(2, &[]);
        let mut tx = Transaction::open_root().unwrap();
        assert_eq!(
            insert_stacking(Some(&inner), &dirt(), 5, Some(&mut tx)).unwrap(),
            5
        );
        drop(tx);
        assert_eq!(amounts(&inner), [0, 0]);
    }

    #[test]
    fn find_extractable_resource_rolls_back_what_it_extracts() {
        let inner = handler(3, &[(0, dirt(), 5), (2, stone(), 7)]);
        let found =
            find_extractable_resource(&inner, |resource| *resource == stone(), None).unwrap();
        assert_eq!(found, Some(stone()));
        assert_eq!(amounts(&inner), [5, 0, 7]);
        assert_eq!(
            find_extractable_resource(&inner, |_| false, None).unwrap(),
            None
        );
    }

    #[test]
    fn extract_first_takes_the_first_resource_that_the_filter_accepts() {
        let inner = handler(3, &[(0, dirt(), 5), (1, stone(), 7), (2, stone(), 7)]);
        let stack = extract_first(Some(&inner), |resource| *resource == stone(), 10, None)
            .unwrap()
            .unwrap();
        assert_eq!(
            stack,
            ResourceStack {
                resource: stone(),
                amount: 10
            }
        );
        assert_eq!(amounts(&inner), [5, 0, 4]);
        assert_eq!(
            extract_first(Some(&inner), |_| true, 0, None).unwrap(),
            None
        );
        assert_eq!(
            extract_first::<ItemResource>(None, |_| true, 1, None).unwrap(),
            None
        );
    }

    #[test]
    fn move_resources_moves_what_the_target_takes() {
        let from = handler(2, &[(0, dirt(), 40), (1, stone(), 10)]);
        let to = ItemStacksResourceHandler::new(1, 25);
        let moved = move_resources(Some(&from), Some(&to), |_| true, 100, None).unwrap();
        // The target has one index of 25: it takes dirt and refuses the stone after it.
        assert_eq!(moved, 25);
        assert_eq!(amounts(&from), [15, 10]);
        assert_eq!(amounts(&to), [25]);
    }

    #[test]
    fn move_resources_uses_the_filter_and_the_amount() {
        let from = handler(2, &[(0, dirt(), 40), (1, stone(), 10)]);
        let to = handler(2, &[]);
        let moved = move_resources(
            Some(&from),
            Some(&to),
            |resource| *resource == stone(),
            4,
            None,
        )
        .unwrap();
        assert_eq!(moved, 4);
        assert_eq!(amounts(&from), [40, 6]);
        assert_eq!(to.get_resource(0), stone());
    }

    #[test]
    fn move_resources_keeps_nothing_when_the_caller_does_not_commit() {
        let from = handler(1, &[(0, dirt(), 40)]);
        let to = handler(1, &[]);
        let mut tx = Transaction::open_root().unwrap();
        assert_eq!(
            move_resources(Some(&from), Some(&to), |_| true, 30, Some(&mut tx)).unwrap(),
            30
        );
        drop(tx);
        assert_eq!(amounts(&from), [40]);
        assert_eq!(amounts(&to), [0]);
    }

    #[test]
    fn move_resources_without_a_handler_or_an_amount_moves_nothing() {
        let from = handler(1, &[(0, dirt(), 40)]);
        assert_eq!(
            move_resources(Some(&from), None, |_| true, 5, None).unwrap(),
            0
        );
        assert_eq!(
            move_resources(None, Some(&from), |_| true, 5, None).unwrap(),
            0
        );
        assert_eq!(
            move_resources(Some(&from), Some(&from), |_| true, 0, None).unwrap(),
            0
        );
    }

    #[test]
    fn move_resources_into_a_voiding_handler_empties_the_source() {
        let from = handler(2, &[(0, dirt(), 40), (1, stone(), 10)]);
        let void = VoidingResourceHandler::<ItemResource>::new();
        let moved = move_resources(Some(&from), Some(&void), |_| true, 1000, None).unwrap();
        assert_eq!(moved, 50);
        assert_eq!(amounts(&from), [0, 0]);
    }

    #[test]
    fn move_stacking_fills_the_target_indices_with_content_first() {
        let from = handler(1, &[(0, dirt(), 10)]);
        let to = handler(3, &[(2, dirt(), 60)]);
        let moved = move_stacking(Some(&from), Some(&to), |_| true, 10, None).unwrap();
        assert_eq!(moved, 10);
        assert_eq!(amounts(&to), [6, 0, 64]);
        // `move_resources` fills the first index.
        let from = handler(1, &[(0, dirt(), 10)]);
        let to = handler(3, &[(2, dirt(), 60)]);
        move_resources(Some(&from), Some(&to), |_| true, 10, None).unwrap();
        assert_eq!(amounts(&to), [10, 0, 60]);
    }

    #[test]
    fn move_first_moves_one_resource_and_returns_it() {
        let from = handler(3, &[(0, dirt(), 5), (1, stone(), 8), (2, stone(), 9)]);
        let to = handler(4, &[]);
        let moved = move_first(Some(&from), Some(&to), |_| true, 100, None)
            .unwrap()
            .unwrap();
        // The first resource is dirt: the stone stays.
        assert_eq!(
            moved,
            ResourceStack {
                resource: dirt(),
                amount: 5
            }
        );
        assert_eq!(amounts(&from), [0, 8, 9]);
    }

    #[test]
    fn move_first_goes_on_with_the_same_resource_at_later_indices() {
        let from = handler(3, &[(0, stone(), 8), (1, dirt(), 5), (2, stone(), 9)]);
        let to = handler(4, &[]);
        let moved = move_first(Some(&from), Some(&to), |_| true, 12, None)
            .unwrap()
            .unwrap();
        assert_eq!(
            moved,
            ResourceStack {
                resource: stone(),
                amount: 12
            }
        );
        assert_eq!(amounts(&from), [0, 5, 5]);
    }

    #[test]
    fn move_first_moves_nothing_that_the_target_refuses() {
        let from = handler(1, &[(0, dirt(), 5)]);
        let to = ItemStacksResourceHandler::new(1, 64).with_validator(|_, _| false);
        assert_eq!(
            move_first(Some(&from), Some(&to), |_| true, 5, None).unwrap(),
            None
        );
        assert_eq!(amounts(&from), [5]);
    }

    #[test]
    fn move_first_stacking_fills_the_target_indices_with_content_first() {
        let from = handler(1, &[(0, dirt(), 10)]);
        let to = handler(3, &[(2, dirt(), 60)]);
        let moved = move_first_stacking(Some(&from), Some(&to), |_| true, 10, None)
            .unwrap()
            .unwrap();
        assert_eq!(moved.amount, 10);
        assert_eq!(amounts(&to), [6, 0, 64]);
    }
}
