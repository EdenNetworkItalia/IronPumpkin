use super::{
    GrindstoneInputs, GrindstonePlace, GrindstoneScreenHandler, GrindstoneTake, InventoryPlayer,
    ItemStack, Ordering, ResultTarget, ScreenHandler, give_result, return_input, take_experience,
};

impl GrindstoneScreenHandler {
    /// Computes the vanilla result and experience and marks the grindstone place event as
    /// pending, like the `createResult` of `NeoForge`'s `GrindstoneMenu`. The player fires it with
    /// [`Self::take_update_event`] after it releases the screen-handler lock.
    pub fn update_result(&mut self) {
        self.xp.store(-1, Ordering::Relaxed);
        self.create_result();
        self.update_event_pending = true;
    }

    pub(super) fn inputs(&self) -> [ItemStack; 2] {
        [Self::INPUT_SLOT, Self::ADDITIONAL_SLOT].map(|slot| self.inventory.get_stack(slot))
    }

    /// Whether the inputs are other ones than those of the current result, as when a plugin
    /// changed them. A click then does not take the result.
    pub(super) fn inputs_changed(&self) -> bool {
        let inputs = self.inputs();
        (0..2).any(|slot| !inputs[slot].are_equal(&self.result_inputs[slot]))
    }

    /// Whether a grindstone place event is pending, and clears it.
    pub const fn take_update_event(&mut self) -> bool {
        std::mem::replace(&mut self.update_event_pending, false)
    }

    /// The current inputs and result for the grindstone place event.
    #[must_use]
    pub fn update_inputs(&self) -> GrindstoneInputs {
        GrindstoneInputs {
            top: self.inventory.get_stack(Self::INPUT_SLOT),
            bottom: self.inventory.get_stack(Self::ADDITIONAL_SLOT),
            output: self.inventory.get_stack(Self::RESULT_SLOT),
        }
    }

    /// Applies what the handlers of the grindstone place event decided for `inputs`. Returns
    /// `false` and changes nothing when the grindstone closed or the inputs or the result changed
    /// while the event fired.
    pub fn apply_update_event(
        &mut self,
        inputs: &GrindstoneInputs,
        place: GrindstonePlace,
    ) -> bool {
        if self.get_behaviour().is_closed()
            || !self
                .inventory
                .get_stack(Self::INPUT_SLOT)
                .are_equal(&inputs.top)
            || !self
                .inventory
                .get_stack(Self::ADDITIONAL_SLOT)
                .are_equal(&inputs.bottom)
            || !self
                .inventory
                .get_stack(Self::RESULT_SLOT)
                .are_equal(&inputs.output)
        {
            return false;
        }
        let (output, xp) = match place {
            GrindstonePlace::Cancelled => (ItemStack::EMPTY.clone(), -1),
            GrindstonePlace::Output { output, xp } => (output, xp),
        };
        self.xp.store(xp, Ordering::Relaxed);
        self.inventory.set_stack(Self::RESULT_SLOT, output);
        self.send_content_updates();
        true
    }

    /// Takes the inputs and the output out of their slots, for the grindstone take event. The take
    /// ends in [`Self::end_take`].
    pub(super) fn begin_take(&mut self, target: ResultTarget) {
        let top = self.inventory.remove_stack(Self::INPUT_SLOT);
        let bottom = self.inventory.remove_stack(Self::ADDITIONAL_SLOT);
        self.take = Some(GrindstoneTake {
            xp: take_experience(&self.xp, &top, &bottom),
            top,
            bottom,
            output: self.inventory.remove_stack(Self::RESULT_SLOT),
            target,
        });
    }

    /// The take that waits for the grindstone take event, and clears it.
    pub const fn take_take_event(&mut self) -> Option<GrindstoneTake> {
        self.take.take()
    }

    /// Gives the inputs of a take back that did not end.
    pub fn return_inputs(&self, take: &GrindstoneTake, player: &dyn InventoryPlayer) {
        return_input(self, Self::INPUT_SLOT, take.top.clone(), player);
        return_input(self, Self::ADDITIONAL_SLOT, take.bottom.clone(), player);
    }

    /// Ends `take` after the grindstone take event: the player gets the output. `top` and `bottom`
    /// are the inputs that the event decided.
    pub fn end_take(
        &mut self,
        take: GrindstoneTake,
        top: ItemStack,
        bottom: ItemStack,
        player: &dyn InventoryPlayer,
    ) {
        return_input(self, Self::INPUT_SLOT, top, player);
        return_input(self, Self::ADDITIONAL_SLOT, bottom, player);
        let slots = (Self::INV_SLOT_START, Self::USE_ROW_SLOT_END);
        give_result(self, take.target, slots, take.output, player);
        if !self.get_behaviour().is_closed() {
            self.update_result();
            self.send_content_updates();
        }
    }
}
