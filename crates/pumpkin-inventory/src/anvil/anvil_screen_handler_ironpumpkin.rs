use super::{
    AnvilInputs, AnvilScreenHandler, AnvilTake, AnvilUpdate, InventoryPlayer, ItemStack, OnPanic,
    Ordering, ResultTarget, ScreenHandler, give_result, return_input,
};

impl AnvilScreenHandler {
    /// Computes the vanilla result with [`Self::create_result`] and marks the anvil update event
    /// as pending, like the `createResult` wrapper of `NeoForge`'s `AnvilMenu`. The player fires
    /// it with [`Self::take_update_event`] after it releases the screen-handler lock.
    pub fn update_result(&mut self, player: &dyn InventoryPlayer) {
        self.create_result(player.has_infinite_materials());
        self.update_event_pending = true;
    }

    pub(super) fn inputs(&self) -> [ItemStack; 2] {
        [0, 1].map(|slot| self.inventory.get_stack(slot))
    }

    /// Whether the inputs are other ones than those of the current result, as when a plugin
    /// changed them. A click then does not take the result.
    pub(super) fn inputs_changed(&self) -> bool {
        let inputs = self.inputs();
        (0..2).any(|slot| !inputs[slot].are_equal(&self.result_inputs[slot]))
    }

    /// Whether an anvil update event is pending, and clears it.
    pub const fn take_update_event(&mut self) -> bool {
        std::mem::replace(&mut self.update_event_pending, false)
    }

    /// Takes the inputs and the output out of their slots, for the anvil craft events. The take
    /// ends in [`Self::end_take`].
    pub(super) fn begin_take(&mut self, target: ResultTarget) {
        self.craft_take = Some(AnvilTake {
            left: self.inventory.remove_stack(0),
            right: self.inventory.remove_stack(1),
            output: self.inventory.remove_stack(2),
            cost: self.repair_cost.swap(0, Ordering::Relaxed),
            repair_item_count_cost: self.repair_item_count_cost.load(Ordering::Relaxed),
            only_renaming: self.only_renaming.load(Ordering::Relaxed),
            target,
        });
    }

    /// The take that waits for the anvil craft events, and clears it.
    pub const fn take_craft_event(&mut self) -> Option<AnvilTake> {
        self.craft_take.take()
    }

    /// Gives the inputs of a take back that did not end.
    pub fn return_inputs(&self, take: &AnvilTake, player: &dyn InventoryPlayer) {
        return_input(self, 0, take.left.clone(), player);
        return_input(self, 1, take.right.clone(), player);
    }

    /// Ends `take` after `AnvilCraftEvent.Pre`. Returns whether the player got the output.
    ///
    /// `returned` is `None` for the vanilla end, which pays the levels, uses the inputs and damages
    /// the anvil. A cancelled event skips that end, and `returned` holds the stacks that its
    /// handlers put back into the left and the right slot.
    ///
    /// The vanilla end is undone for a player that left, which cannot pay the levels: the inputs
    /// fall to the ground and the output vanishes.
    pub fn end_take(
        &mut self,
        take: AnvilTake,
        player: &dyn InventoryPlayer,
        returned: Option<[ItemStack; 2]>,
    ) -> bool {
        let rest = returned.or_else(|| {
            let _undo = OnPanic(|| self.return_inputs(&take, player));
            take.pay_after_event(player)
                .then(|| [ItemStack::EMPTY.clone(), take.use_inputs(player)])
        });
        let is_done = rest.is_some();
        let inputs = rest.unwrap_or([take.left, take.right]);
        for (slot, input) in inputs.into_iter().enumerate() {
            return_input(self, slot, input, player);
        }
        if is_done {
            give_result(self, take.target, (3, 39), take.output, player);
        }
        is_done
    }

    /// The current inputs and result for the anvil update event. `None` when the left input is
    /// empty, as `NeoForge` fires the event only for a left input.
    #[must_use]
    pub fn update_inputs(&self) -> Option<AnvilInputs> {
        let left = self.inventory.get_stack(0);
        if left.is_empty() {
            return None;
        }
        Some(AnvilInputs {
            left,
            right: self.inventory.get_stack(1),
            name: self.item_name.clone(),
            output: self.inventory.get_stack(2),
            xp_cost: self.get_cost(),
            material_cost: self.repair_item_count_cost.load(Ordering::Relaxed),
        })
    }

    /// Applies what the handlers of the anvil update event decided for `inputs`
    /// (`CommonHooks.onAnvilUpdate`). Returns `false` and changes nothing when the inputs or the
    /// result changed while the event fired.
    pub fn apply_update_event(&mut self, inputs: &AnvilInputs, update: AnvilUpdate) -> bool {
        if !self.inventory.get_stack(0).are_equal(&inputs.left)
            || !self.inventory.get_stack(1).are_equal(&inputs.right)
            || !self.inventory.get_stack(2).are_equal(&inputs.output)
            || self.item_name != inputs.name
        {
            return false;
        }
        let (output, xp_cost, material_cost) = match update {
            AnvilUpdate::Cancelled => (ItemStack::EMPTY.clone(), 0, 0),
            AnvilUpdate::Result {
                output,
                xp_cost,
                material_cost,
            } => (output, xp_cost.max(0), material_cost),
        };
        self.inventory.set_stack(2, output);
        self.set_repair_cost(xp_cost);
        self.repair_item_count_cost
            .store(material_cost, Ordering::Relaxed);
        self.send_content_updates();
        true
    }
}
