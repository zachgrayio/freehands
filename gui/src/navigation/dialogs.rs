//! Session and worktree dialogs retain their target across catalog updates.
use super::{Action, Navigation};
use std::path::PathBuf;
use zgui::{
    prelude::*,
    reactive::{LocalStorage, RwSignal, Signal},
};
use zgui_ui::prelude::*;

// Keep the target independent of changes to the catalog while the dialog is open.
pub(crate) fn confirm_delete(nav: Navigation) -> impl IntoView {
    view! {
        AlertDialog(open=nav.confirm) {
            AlertDialogContent {
                AlertDialogHeader {
                    AlertDialogTitle {"Delete session?"}
                    AlertDialogDescription {{move || nav.deletion.with(|target| {
                        let Some(row) = target else {return String::new()};
                        format!("This will end “{}” ({}) if running and move its history to the session trash. Workspace files will not be deleted.",row.title,row.id.chars().take(8).collect::<String>())
                    })}}
                }
                AlertDialogFooter {
                    AlertDialogCancel {"Cancel"}
                    AlertDialogAction(variant=ButtonVariant::Destructive,on:click=move |_| {
                        if let Some(row)=nav.deletion.get_untracked() {nav.request(Action::Delete(row.id));}
                    }) {"Delete session"}
                }
            }
        }
    }
}

pub(crate) fn rename_dialog(nav: Navigation) -> impl IntoView {
    let disabled =
        Signal::derive_local(move || nav.disabled() || nav.title.with(|s| s.trim().is_empty()));
    let rename = move || {
        if !disabled.get_untracked() {
            nav.request(Action::Rename(
                nav.rename_id.get_untracked(),
                nav.title.get_untracked().trim().to_string(),
            ));
            nav.renaming.set(false);
        }
    };
    view! {
        Dialog(open=nav.renaming) {
            DialogContent {
                DialogHeader {
                    DialogTitle {"Rename session"}
                    DialogDescription {"Change the title shown in the sidebar and session list."}
                }
                Input(value=nav.title,label="Session title",on_change=UnsyncCallback::new(move |s:String|nav.title.set(s)),on:key_down=move |ev| {
                    if matches!(ev.key,Key::Named(NamedKey::Enter)) {
                        ev.prevent_default();
                        rename();
                    }
                })
                DialogFooter {
                    DialogClose(variant=ButtonVariant::Outline) {"Cancel"}
                    Button(disabled=disabled,on:click=move |_|rename()) {"Rename"}
                }
            }
        }
    }
}

pub(super) fn worktree_dialog(
    nav: Navigation,
    path: RwSignal<PathBuf>,
    open: RwSignal<bool, LocalStorage>,
    filter: RwSignal<String, LocalStorage>,
) -> impl IntoView {
    let branch = RwSignal::new_local(String::new());
    view! {
        Dialog(open=open) {
            DialogContent {
                DialogHeader {
                    DialogTitle {"New worktree"}
                    DialogDescription {{format!("Create an isolated checkout from HEAD in {} and start a session there.",path.get_untracked().display())}}
                }
                Input(value=branch,label="Branch name",placeholder="Branch name (optional)",on_change=UnsyncCallback::new(move |s:String|branch.set(s)))
                DialogFooter {
                    DialogClose(variant=ButtonVariant::Outline) {"Cancel"}
                    DialogClose(on:click=move |_| {
                        filter.set(String::new());
                        nav.request(Action::Worktree(path.get_untracked(),branch.get_untracked().trim().to_string()));
                        branch.set(String::new());
                    }) {"Create and start"}
                }
            }
        }
    }
}
