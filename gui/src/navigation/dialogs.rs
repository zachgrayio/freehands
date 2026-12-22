//! Session and worktree dialogs retain their target across catalog updates.
use super::{Action, CleanupKind, Navigation};
use std::path::PathBuf;
use zgui::{
    prelude::*,
    reactive::{LocalStorage, RenderEffect, RwSignal, Signal},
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

pub(crate) fn confirm_cleanup(nav: Navigation) -> impl IntoView {
    let open = RwSignal::new_local(false);
    let offer = RwSignal::new(None::<super::CleanupOffer>);
    // Never replace the target of an open confirmation if another worker exits.
    let prompt = RenderEffect::new(move |_| {
        if !open.get()
            && let Some(next) = nav.state.with(|s| s.cleanup.clone())
            && offer.with_untracked(|o| o.as_ref().is_none_or(|prev| prev.id != next.id))
        {
            offer.set(Some(next));
            open.set(true);
        }
    });
    on_cleanup_local(move || drop(prompt));
    let kind = move || {
        offer.with(|o| {
            o.as_ref()
                .map(|o| o.kind)
                .unwrap_or(CleanupKind::KeepWorktree)
        })
    };
    let title = move || match kind() {
        CleanupKind::KeepWorktree => "Worktree kept",
        CleanupKind::RemoveWorktree => "Remove worktree?",
        CleanupKind::DeleteSessions => "Delete all sessions in this workspace?",
        CleanupKind::DeleteFolder => "Permanently delete this folder?",
    };
    let label = move || match kind() {
        CleanupKind::KeepWorktree => "",
        CleanupKind::RemoveWorktree => "Remove worktree",
        CleanupKind::DeleteSessions => "Delete sessions",
        CleanupKind::DeleteFolder => "Delete folder",
    };
    view! {
        AlertDialog(open=open) {
            AlertDialogContent {
                AlertDialogHeader {
                    AlertDialogTitle {{title}}
                    AlertDialogDescription {{move || offer.with(|s|s.as_ref().map(|o| {
                        // The native description collapses newlines. Keep a visible separator.
                        o.message.replace("\n\n", " — ")
                    }).unwrap_or_default())}}
                }
                AlertDialogFooter {
                    AlertDialogCancel(on:click=move |_| {
                        if let Some(id)=offer.with_untracked(|s|s.as_ref().map(|o|o.id.clone())) {
                            nav.request(Action::CancelCleanup(id));
                        }
                    }) {"Cancel"}
                    if move || kind()!=CleanupKind::KeepWorktree {
                        AlertDialogAction(variant=ButtonVariant::Destructive,on:click=move |_| {
                            if let Some(id)=offer.with_untracked(|s|s.as_ref().map(|o|o.id.clone())) {
                                nav.request(Action::ConfirmCleanup(id));
                            }
                        }) {{label}}
                    }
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
