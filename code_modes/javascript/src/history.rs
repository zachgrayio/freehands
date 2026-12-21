//! Layers keep lexical environments alive, not copies of their contents.
//! Store only new declarations and the old values of reassigned mutable slots.
use anyhow::{Context, Result, ensure};
use freehands_code_mode::Binding;
use std::collections::BTreeMap;
use v8::{Function, Global, Local, PinScope, Value};

type Restore = (Global<Function>, Global<Value>);
struct Slot {
    name: String,
    read: Global<Function>,
    write: Option<Global<Function>>,
}

impl Slot {
    fn get<'s>(&self, scope: &mut PinScope<'s, '_>) -> Result<Local<'s, Value>> {
        let reader = Local::new(scope, &self.read);
        let recv = v8::undefined(scope).into();
        reader
            .call(scope, recv, &[])
            .context("Cannot read notebook binding")
    }
}

pub struct Layer {
    pub title: String,
    evaluator: Option<Global<Function>>,
    slots: Vec<Slot>,
    undo: Vec<Restore>,
}

impl Layer {
    pub fn capture(
        scope: &mut PinScope,
        title: &str,
        names: BTreeMap<String, bool>,
        results: Local<v8::Array>,
    ) -> Result<Self> {
        let mut index = 0;
        let mut next = || -> Result<Global<Function>> {
            index += 1;
            let value = results
                .get_index(scope, index)
                .context("Missing lexical accessor")?;
            Ok(Global::new(scope, Local::<Function>::try_from(value)?))
        };
        // A cell without declarations doesn't need its own eval environment.
        let evaluator = (!names.is_empty()).then(&mut next).transpose()?;
        let mut slots = Vec::with_capacity(names.len());
        for (name, mutable) in names {
            slots.push(Slot {
                name,
                read: next()?,
                write: mutable.then(&mut next).transpose()?,
            });
        }
        Ok(Self {
            title: title.chars().take(256).collect(),
            evaluator,
            slots,
            undo: Vec::new(),
        })
    }
}

#[derive(Default)]
pub struct History(pub Vec<Layer>);

fn restore(scope: &mut PinScope, changes: Vec<Restore>) -> Result<()> {
    let recv = v8::undefined(scope).into();
    for (write, old) in changes {
        let writer = Local::new(scope, write);
        let arg = Local::new(scope, old);
        writer
            .call(scope, recv, &[arg])
            .context("Could not restore notebook binding")?;
    }
    Ok(())
}

impl History {
    fn slots(&self) -> impl Iterator<Item = &Slot> {
        self.0.iter().flat_map(|layer| &layer.slots)
    }
    pub fn check_limits(&self, names: &BTreeMap<String, bool>) -> Result<()> {
        use std::collections::HashSet;
        ensure!(
            self.0.len() < 2048 && self.slots().count() + names.len() <= 4096,
            "Notebook history full. Pop cells or reset the notebook."
        );
        let visible: HashSet<_> = self
            .slots()
            .map(|slot| &slot.name)
            .chain(names.keys())
            .collect();
        ensure!(
            visible.len() <= 512,
            "Maximum 512 visible notebook bindings"
        );
        Ok(())
    }
    pub fn evaluator(&self) -> Option<&Global<Function>> {
        self.0
            .iter()
            .rev()
            .find_map(|layer| layer.evaluator.as_ref())
    }
    pub fn pop(&mut self, scope: &mut PinScope) -> Result<String> {
        let layer = self.0.pop().context("Notebook is empty")?;
        restore(scope, layer.undo)?;
        Ok(layer.title)
    }
    // Include shadowed slots: closures can still refer to those names.
    fn mutable(&self) -> impl Iterator<Item = (&Slot, &Global<Function>)> {
        self.slots().filter_map(|s| Some((s, s.write.as_ref()?)))
    }
    pub fn before(&self, scope: &mut PinScope) -> Result<Vec<Global<Value>>> {
        self.mutable()
            .map(|(slot, _)| {
                let value = slot.get(scope)?;
                Ok(Global::new(scope, value))
            })
            .collect()
    }
    pub fn finish(
        &mut self,
        scope: &mut PinScope,
        before: Vec<Global<Value>>,
        result: Result<Layer>,
    ) -> Result<()> {
        let mut changes = Vec::new();
        for ((slot, write), old) in self.mutable().zip(before) {
            let current = slot.get(scope)?;
            if !current.same_value(Local::new(scope, &old)) {
                changes.push((write.clone(), old));
            }
        }
        match result {
            Ok(mut layer) => {
                layer.undo = changes;
                self.0.push(layer);
                Ok(())
            }
            Err(error) => {
                restore(scope, changes)?;
                Err(error)
            }
        }
    }
    pub fn bindings(&self, scope: &mut PinScope) -> Result<Vec<Binding>> {
        let visible: BTreeMap<_, _> = self.slots().map(|s| (&s.name, s)).collect();
        visible
            .into_iter()
            .map(|(name, slot)| {
                let value = slot.get(scope)?;
                let group = if value.is_function() {
                    "Functions"
                } else {
                    "Values"
                };
                // Inspect only primitives. Never call user getters, toString
                // or custom printers while building the completion snapshot.
                let kind = value.type_of(scope).to_rust_string_lossy(scope);
                let detail = if value.is_boolean() || value.is_number() || value.is_null() {
                    format!("{kind} = {}", value.to_rust_string_lossy(scope))
                } else if let Ok(s) = Local::<v8::String>::try_from(value) {
                    if s.length() <= 120 {
                        format!("string = {:?}", s.to_rust_string_lossy(scope))
                    } else {
                        format!("string ({} UTF-16 units)", s.length())
                    }
                } else {
                    kind
                };
                Ok((group.into(), name.clone(), detail))
            })
            .collect()
    }
}
