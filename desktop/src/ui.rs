//! Rendering and widget identities for the native interface.
use super::*;
use eframe::egui::RichText;

pub(super) fn token_id() -> egui::Id {
    egui::Id::unique("setup-token")
}
pub(super) fn message_id() -> egui::Id {
    egui::Id::unique("draft-message")
}

impl Desktop {
    fn compose(&mut self, ui: &mut egui::Ui) {
        ui.heading(RichText::new("Send a message").strong().size(25.0));
        ui.add_space(8.0);
        ui.label("Profile");
        ui.add_enabled_ui(self.job.is_none(), |ui| {
            let before = self.selected.clone();
            ui.horizontal_wrapped(|ui| {
                egui::ComboBox::from_id_salt("profile")
                    .selected_text(self.selected.as_deref().unwrap_or("Active CLI profile"))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.selected, None, "Active CLI profile");
                        for (name, default) in &self.profiles {
                            let label = if *default {
                                format!("{name} (default)")
                            } else {
                                name.clone()
                            };
                            ui.selectable_value(&mut self.selected, Some(name.clone()), label);
                        }
                    });
                if ui.button("Refresh").clicked() || self.selected != before {
                    self.refresh(ui.ctx());
                }
            });
        });
        if let DraftDestination::Ready(sender) = &self.destination {
            ui.label(
                RichText::new(format!(
                    "To  {}  ·  {}  ·  {}",
                    sender.chat().name,
                    sender.chat().id,
                    sender.profile()
                ))
                .strong(),
            );
        }
        if matches!(self.destination, DraftDestination::Unavailable)
            && self.job.is_none()
            && self.notice.is_empty()
        {
            ui.label(
                "Choose a profile and refresh its destination, or connect a bot in Bot setup.",
            );
        }
        ui.add_space(8.0);
        let message_label = ui.label("Message");
        let editor = ui
            .add(
                egui::TextEdit::multiline(&mut self.message)
                    .id(message_id())
                    .desired_rows(7)
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(message_label.id);
        ui.label("Attachment (optional)");
        let mut file_changed = ui
            .add(
                egui::TextEdit::singleline(&mut self.attachment)
                    .id_salt("draft-attachment")
                    .hint_text("Drop one file here or enter its path")
                    .desired_width(f32::INFINITY),
            )
            .changed();
        if ui.is_enabled() {
            ui.input(|input| match input.raw.dropped_files.as_slice() {
                [] => (),
                [file] if let Some(path) = file.path().to_str() => {
                    self.attachment = path.into();
                    file_changed = true;
                }
                _ => self.notice = "Choose one local file with a Unicode path.".into(),
            });
        }
        if !self.attachment.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label("Caption up to 1024 characters including label · 50 MB file limit");
                if ui.button("Clear file").clicked() {
                    self.attachment.clear();
                    file_changed = true;
                }
            });
        }
        if editor.changed() || file_changed {
            self.draft_changed(ui.ctx());
        }
        if ui
            .add_enabled(
                self.job.is_none()
                    && matches!(self.destination, DraftDestination::Ready(_))
                    && (!self.message.trim().is_empty() || !self.attachment.is_empty()),
                primary_button(if self.attachment.is_empty() {
                    "Send message"
                } else {
                    "Send document"
                }),
            )
            .clicked()
            && let DraftDestination::Ready(sender) = &self.destination
        {
            let sender = Arc::clone(sender);
            let text = self.message.clone();
            let file = self.attachment.clone();
            self.start(ui.ctx(), Operation::Send, move |client| {
                if file.is_empty() {
                    sender.send(&text, client)
                } else {
                    sender.send_document(std::path::Path::new(&file), &text, client)
                }
                .map(Event::Sent)
            });
        }
    }

    fn connect(&mut self, ui: &mut egui::Ui) {
        ui.heading(RichText::new("Connect a bot").strong().size(25.0));
        ui.add_space(8.0);
        if let Some(saved) = &self.saved {
            ui.label(format!(
                "Saved profile ‘{}’ for {} (chat {}).",
                saved.profile(),
                saved.chat().name,
                saved.chat().id
            ));
            if ui.add(primary_button("Send test message")).clicked() {
                let saved = Arc::clone(saved);
                self.start(ui.ctx(), Operation::Send, move |client| {
                    saved.send(client).map(Event::Tested)
                });
            }
            if ui.button("Continue to messages").clicked() {
                self.page = Page::Send;
                self.leave_setup(ui.ctx());
            }
            return;
        }
        if let Some(setup) = &self.setup {
            ui.label(RichText::new(setup.bot_name()).strong());
            if let Some(link) = setup.pairing_link() {
                ui.hyperlink_to("Open pairing link in Telegram", link);
                ui.label(match self.form.method {
                    Method::Group => "Select the group in Telegram, then check for the chat here.",
                    _ => "Press Start in Telegram, then check for the chat here.",
                });
                if ui.add(primary_button("Check for chat")).clicked()
                    && let Some(mut setup) = self.setup.take()
                {
                    self.start(ui.ctx(), Operation::Pair, move |client| {
                        let error = match setup.check_pairing(client) {
                            Err(error) => Some(error),
                            Ok(()) if setup.destination().is_none() => Some(TgsError::usage("The pairing message has not arrived yet. Check again after starting the bot.")),
                            Ok(()) => None,
                        };
                        Ok(Event::Setup(setup, error))
                    });
                }
            } else if let Some(chat) = setup.destination() {
                ui.label(format!("{} · {} · {}", chat.name, chat.kind, chat.id));
                ui.label(format!(
                    "Save this destination for profile ‘{}’?",
                    self.form.name
                ));
                if ui.add(primary_button("Save profile")).clicked()
                    && let Some(setup) = self.setup.take()
                {
                    self.invalidate_edited_destination();
                    self.start(ui.ctx(), Operation::Save, move |_| {
                        Ok(match setup.save_for_test() {
                            Ok(saved) => Event::Saved(saved),
                            Err(warning) if warning.configuration_committed() => {
                                Event::CleanupPending(warning.to_string())
                            }
                            Err(error) => Event::Setup(setup, Some(error)),
                        })
                    });
                    return;
                }
            }
            if ui.button("Cancel setup").clicked() {
                self.setup = None;
                self.notice.clear();
            }
            return;
        }
        if !self.profiles.is_empty() {
            let current = self.form.editing.as_ref().map(|_| self.form.name.clone());
            let mut selected = current.clone();
            egui::ComboBox::from_id_salt("edit-profile")
                .selected_text(current.as_deref().unwrap_or("New profile"))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut selected, None, "New profile");
                    for (name, _) in &self.profiles {
                        ui.selectable_value(&mut selected, Some(name.clone()), name);
                    }
                });
            if selected != current {
                self.edit_profile(selected);
            }
        }
        let editing = self.form.editing.is_some();
        if let Some(edit) = &self.form.editing {
            if self.form.confirm_remove {
                ui.label(format!(
                    "Remove ‘{}’ from this computer? The Telegram bot will remain active.",
                    self.form.name
                ));
                let action = if let Some((name, chat)) = edit.replacement_default() {
                    let destination = chat.map_or_else(
                        || "no saved destination".to_owned(),
                        |id| format!("chat {id}"),
                    );
                    ui.label(format!("New default profile: ‘{name}’ ({destination})."));
                    "Remove and switch default"
                } else {
                    "Confirm removal"
                };
                if ui.button(action).clicked() {
                    let edit = Arc::clone(edit);
                    self.invalidate_edited_destination();
                    self.start(ui.ctx(), Operation::Save, move |_| match edit.remove() {
                        Ok(()) => Ok(Event::Removed),
                        Err(warning) if warning.configuration_committed() => {
                            Ok(Event::CleanupPending(warning.to_string()))
                        }
                        Err(error) => Err(error),
                    });
                } else if ui.button("Cancel").clicked() {
                    self.form.confirm_remove = false;
                }
                return;
            }
            if ui.button("Remove local profile").clicked() {
                self.form.confirm_remove = true;
                return;
            }
        } else {
            let name_label = ui.label("New profile name");
            ui.add(
                egui::TextEdit::singleline(&mut self.form.name)
                    .id_salt("setup-name")
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(name_label.id);
        }
        let token_label = ui.label(if editing {
            "Bot token (leave blank to keep saved token)"
        } else {
            "Bot token"
        });
        let mut password = egui::TextEdit::singleline(&mut self.form.token)
            .id(token_id())
            .password(true)
            .desired_width(f32::INFINITY)
            .show(ui);
        password.response.response.labelled_by(token_label.id);
        // Password masking alone leaves plaintext history in the shared egui context.
        password.state.clear_undoer();
        password.state.store(ui.ctx(), token_id());
        let protected = self
            .form
            .editing
            .as_ref()
            .is_some_and(|edit| edit.uses_keyring());
        ui.add_enabled(
            !protected,
            egui::Checkbox::new(&mut self.form.secure, "Store token in the OS keyring"),
        );
        ui.hyperlink_to(
            "Get a token with /newbot in BotFather",
            "https://t.me/BotFather",
        );
        ui.add_space(8.0);
        ui.label("Destination");
        ui.horizontal_wrapped(|ui| {
            ui.radio_value(&mut self.form.method, Method::Private, "Private chat");
            ui.radio_value(&mut self.form.method, Method::Group, "Group");
            ui.radio_value(&mut self.form.method, Method::Known, "Chat ID or @channel");
        });
        if self.form.method == Method::Known {
            ui.add(
                egui::TextEdit::singleline(&mut self.form.chat)
                    .id_salt("setup-chat")
                    .hint_text("Chat ID or @channel"),
            );
        }
        let ready = !self.form.name.is_empty()
            && (editing || !self.form.token.is_empty())
            && (self.form.method != Method::Known || !self.form.chat.is_empty());
        if ui
            .add_enabled(ready, primary_button("Verify bot"))
            .clicked()
        {
            let env = self.environment.clone();
            let name = self.form.name.clone();
            let token = self.form.token.clone();
            let edit = self.form.editing.clone();
            let method = self.form.method;
            let secure = self.form.secure;
            let chat = self.form.chat.clone();
            self.start(ui.ctx(), Operation::Verify, move |client| {
                let choice = match method {
                    Method::Private => DestinationChoice::Private,
                    Method::Group => DestinationChoice::Group,
                    Method::Known => DestinationChoice::Chat(&chat),
                };
                let setup = match edit {
                    Some(edit) => edit.verify(token, choice, client)?,
                    None => NewProfile::begin(&env, name, token, choice, client)?,
                }
                .with_keyring(secure);
                Ok(Event::Setup(Box::new(setup), None))
            });
        }
    }
}

fn primary_button(text: &'static str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text).strong().color(egui::Color32::WHITE))
        .fill(egui::Color32::from_rgb(35, 91, 147))
        .min_size(egui::vec2(110.0, 32.0))
}

impl eframe::App for Desktop {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        self.render(ui);
    }
}

impl Desktop {
    pub(super) fn render(&mut self, ui: &mut egui::Ui) {
        // Finish a multi-part send or atomic profile update before closing.
        if self
            .job
            .as_ref()
            .is_some_and(|job| matches!(job.operation, Operation::Send | Operation::Save))
            && ui.ctx().input(|input| input.viewport().close_requested())
        {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        self.poll(ui.ctx());
        egui::CentralPanel::default()
            .frame(egui::Frame::central_panel(ui.style()).inner_margin(24))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 9.0;
                ui.spacing_mut().interact_size.y = 28.0;
                ui.style_mut()
                    .text_styles
                    .insert(egui::TextStyle::Body, egui::FontId::proportional(15.0));
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.add_enabled_ui(
                        self.job
                            .as_ref()
                            .is_none_or(|job| job.operation == Operation::Preview),
                        |ui| {
                            ui.add_enabled_ui(self.job.is_none(), |ui| {
                                let before = self.page;
                                ui.horizontal(|ui| {
                                    ui.selectable_value(&mut self.page, Page::Send, "Send");
                                    ui.selectable_value(&mut self.page, Page::Connect, "Bot setup");
                                });
                                if self.page != before {
                                    if before == Page::Connect {
                                        self.leave_setup(ui.ctx());
                                    } else {
                                        self.notice.clear();
                                    }
                                }
                            });
                            ui.separator();
                            ui.add_space(8.0);
                            match self.page {
                                Page::Send => self.compose(ui),
                                Page::Connect => self.connect(ui),
                            }
                        },
                    );
                    ui.add_space(8.0);
                    if let Some(job) = &self.job {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(job.operation.progress());
                        });
                    } else if !self.notice.is_empty() {
                        ui.separator();
                        ui.label(&self.notice);
                    }
                });
            });
    }
}
