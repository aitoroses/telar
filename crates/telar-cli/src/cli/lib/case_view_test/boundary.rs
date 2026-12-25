use core::cell::RefCell;

type Hook = Box<dyn FnOnce()>;

thread_local! {
    static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
}

pub(super) fn set(hook: impl FnOnce() + 'static) {
    HOOK.with_borrow_mut(|slot| *slot = Some(Box::new(hook)));
}

pub(in super::super) fn run() {
    if let Some(hook) = HOOK.with_borrow_mut(Option::take) {
        hook();
    }
}
