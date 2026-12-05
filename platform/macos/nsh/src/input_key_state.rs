#[repr(C)]
#[derive(Default)]
pub(crate) struct ShiftTap {
    started: f64,
    held: bool,
    pub(crate) pending: bool,
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn taishen_shift_tap_changed(
    tap: &mut ShiftTap,
    shift_key: bool,
    shift_held: bool,
    other_modifiers: bool,
    timestamp: f64,
) -> bool {
    if !shift_key {
        tap.pending = false;
        return false;
    }

    let previously_held = tap.held;
    tap.held = shift_held;
    if shift_held {
        tap.pending = !previously_held && !other_modifiers;
        tap.started = timestamp;
        return false;
    }

    let toggle =
        previously_held && tap.pending && !other_modifiers && timestamp - tap.started <= 0.3;
    tap.pending = false;
    toggle
}
