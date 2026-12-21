//! No event sources exist outside a cell. Never reuse a worker with an
//! outstanding continuation, even if the outer promise already fulfilled.
use anyhow::{Result, bail};
use v8::{Global, Local, PinScope, Promise, PromiseState};

#[derive(Default)]
pub struct Promises {
    all: Vec<Global<Promise>>,
    overflow: bool,
}

pub fn init(scope: &mut PinScope, args: v8::FunctionCallbackArguments, _: v8::ReturnValue) {
    let Ok(promise) = Local::<Promise>::try_from(args.get(0)) else {
        return;
    };
    let handle = Global::new(scope, promise);
    if let Some(set) = scope.get_slot_mut::<Promises>() {
        if set.all.len() < 65536 {
            set.all.push(handle);
        } else {
            set.overflow = true;
        }
    }
}

impl Promises {
    pub fn check(self, scope: &mut PinScope, discard: &mut bool) -> Result<()> {
        if self.overflow {
            *discard = true;
            bail!("Too many promises in one cell");
        }
        let mut rejected = None;
        for handle in self.all {
            let promise = Local::new(scope, handle);
            match promise.state() {
                PromiseState::Pending => {
                    *discard = true;
                    bail!(
                        "Unresolved promise: no pending JavaScript events. Cannot safely resume this worker."
                    );
                }
                PromiseState::Rejected if !promise.has_handler() && rejected.is_none() => {
                    rejected = Some(promise.result(scope));
                }
                _ => {}
            }
        }
        if let Some(error) = rejected {
            bail!(
                "Unhandled rejection: {}",
                crate::runtime::exception(scope, error)
            );
        }
        Ok(())
    }
}
