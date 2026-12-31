//! Recording-only controls shared by the desktop applications. The host owns
//! configuration, inheritance and activation. Opening a popup never grabs keys.
#[cfg(target_os = "linux")]
mod inhibit;

use egui::{Button, Context, Event, Key, Modifiers, RichText, Ui, vec2};
use ovenling_hotkeys::{Binding, KeyChord, ShortcutCheck, settings::Action};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edit {
    Set(Vec<KeyChord>),
    Restore,
}

#[derive(Default)]
pub struct Recorder {
    open: Option<&'static str>,
    replacement: Option<usize>,
    #[cfg(target_os = "linux")]
    guard: Option<inhibit::Guard>,
    recording: bool,
    conflicts: Option<ovenling_hotkeys::Recording>,
    pending: Option<KeyChord>,
    checking: Option<(KeyChord, ShortcutCheck)>,
    super_down: bool,
    error: Option<String>,
}

impl Recorder {
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }
    pub fn recording(&self) -> bool {
        self.recording
    }

    pub fn close(&mut self) {
        *self = Self::default();
    }

    fn stop(&mut self) {
        #[cfg(target_os = "linux")]
        {
            self.guard = None;
        }
        self.conflicts = None;
        self.pending = None;
        self.checking = None;
        self.recording = false;
        self.replacement = None;
        self.error = None;
        self.super_down = false;
    }

    /// Run before application commands, so e.g. Ctrl+S records instead of saving.
    pub fn input(&mut self, ctx: &Context) {
        if self.is_open() {
            ctx.input_mut(|i| {
                if !i.focused {
                    self.close();
                    return;
                }
                self.capture(&mut i.events);
            });
            if self.recording
                && let Some(listener) = &mut self.conflicts
            {
                if let Some(error) = listener.poll() {
                    self.recording = false;
                    self.error = Some(error);
                    self.conflicts = None;
                } else {
                    ctx.request_repaint_after(std::time::Duration::from_millis(32));
                }
            }
        }
    }

    fn capture(&mut self, events: &mut Vec<Event>) {
        let recording = self.recording;
        events.retain(|event| {
            if let Event::Key {
                key: Key::Escape,
                pressed: true,
                repeat: false,
                ..
            } = event
            {
                if recording || self.checking.is_some() {
                    self.stop();
                    return false;
                }
                if self.is_open() {
                    self.close();
                    return false;
                }
            }
            if !recording {
                return true;
            }
            match event {
                Event::Key {
                    key,
                    physical_key,
                    pressed,
                    repeat,
                    modifiers,
                    ..
                } => {
                    let name = key.name();
                    if matches!(name, "SuperLeft" | "SuperRight") {
                        self.super_down = *pressed;
                    } else if *pressed && !*repeat && self.recording {
                        let key = match name {
                            "Plus" | "Colon" | "Questionmark" | "Pipe" | "Exclamationmark"
                            | "OpenCurlyBracket" | "CloseCurlyBracket" => {
                                physical_key.unwrap_or(*key)
                            }
                            _ => *key,
                        };
                        self.key(key, *modifiers);
                    }
                }
                Event::Copy if self.recording => self.key(Key::C, Modifiers::CTRL),
                Event::Cut if self.recording => self.key(Key::X, Modifiers::CTRL),
                Event::Paste(_) if self.recording => self.key(Key::V, Modifiers::CTRL),
                Event::Text(_) | Event::Copy | Event::Cut | Event::Paste(_) => {}
                _ => return true,
            }
            false
        });
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) {
        self.record_name(key.name(), modifiers);
    }

    /// Use winit's unshifted key name or character before clipboard and menu
    /// accelerators consume it. Pure modifiers keep the recorder armed.
    pub fn record_name(&mut self, name: &str, modifiers: Modifiers) {
        if !self.recording {
            return;
        }
        let name = match name {
            "Control" | "Alt" | "Shift" | "Meta" | "Super" | "AltGraph" => return,
            "ControlLeft" | "ControlRight" | "ShiftLeft" | "ShiftRight" | "AltLeft"
            | "AltRight" | "SuperLeft" | "SuperRight" => return,
            "Equals" => "Equal",
            "OpenBracket" => "BracketLeft",
            "CloseBracket" => "BracketRight",
            "Quote" => "Apostrophe",
            " " => "Space",
            "+" => "Plus",
            "ArrowLeft" => "Left",
            "ArrowRight" => "Right",
            "ArrowUp" => "Up",
            "ArrowDown" => "Down",
            "ContextMenu" => "Menu",
            "BrightnessUp" => "MonBrightnessUp",
            "BrightnessDown" => "MonBrightnessDown",
            "MediaPlayPause" => "AudioPlay",
            "MediaTrackNext" => "AudioNext",
            "MediaTrackPrevious" => "AudioPrev",
            "MediaStop" => "AudioStop",
            "AudioVolumeMute" => "AudioMute",
            "AudioVolumeDown" => "AudioLowerVolume",
            "AudioVolumeUp" => "AudioRaiseVolume",
            "LaunchMail" => "Mail",
            name => name,
        };
        let Ok(key) = name.parse::<KeyChord>() else {
            self.error = Some("Choose a different trigger key.".into());
            return;
        };
        self.record(key.keysym, modifiers);
    }

    /// Native hosts may supply the unshifted symbol before egui translation.
    pub fn record(&mut self, keysym: u32, modifiers: Modifiers) {
        if !self.recording {
            return;
        }
        if keysym == 0xff1b {
            self.stop();
            return;
        }
        let Some(chord) = KeyChord::from_keysym(
            keysym,
            modifiers.ctrl,
            modifiers.alt,
            modifiers.shift,
            self.super_down || modifiers.mac_cmd || (modifiers.command && !modifiers.ctrl),
        ) else {
            return;
        };
        if let Err(error) = ovenling_hotkeys::validate(&[Binding {
            id: 1,
            chord: chord.clone(),
            description: String::new(),
        }]) {
            self.error = Some(error);
        } else {
            self.conflicts = None;
            self.pending = Some(chord);
            self.error = None;
            self.recording = false;
        }
    }

    fn finish_recording(
        &mut self,
        ctx: &Context,
        action: Action,
        keys: &[KeyChord],
        check: impl FnOnce(&KeyChord) -> Result<ShortcutCheck, String>,
    ) -> Option<Edit> {
        if let Some(chord) = self.pending.take() {
            if let Some(index) = keys.iter().position(|key| key == &chord) {
                if self.replacement == Some(index) {
                    self.stop();
                } else {
                    self.error = Some(format!("{chord} is already assigned to {}.", action.label));
                }
                return None;
            }
            match check(&chord) {
                Ok(probe) => self.checking = Some((chord, probe)),
                Err(error) => {
                    self.error = Some(error);
                    return None;
                }
            }
        }
        let (chord, probe) = self.checking.take()?;
        match probe.poll() {
            None => {
                self.checking = Some((chord, probe));
                ctx.request_repaint_after(std::time::Duration::from_millis(16));
                None
            }
            Some(Err(error)) => {
                self.error = Some(error);
                None
            }
            Some(Ok(())) => {
                let mut changed = keys.to_vec();
                if let Some(index) = self.replacement {
                    *changed.get_mut(index)? = chord;
                } else {
                    changed.push(chord);
                }
                self.stop();
                ctx.request_repaint();
                Some(Edit::Set(changed))
            }
        }
    }

    /// Show one action and its binding buttons in the current visual style.
    /// The host checks other actions in its draft before probing the desktop.
    pub fn row(
        &mut self,
        ui: &mut Ui,
        action: Action,
        keys: &[KeyChord],
        check: impl FnOnce(&KeyChord) -> Result<ShortcutCheck, String>,
    ) -> Option<Edit> {
        ui.push_id(("global-shortcut", action.name), |ui| {
            let selected = self.open == Some(action.name);
            let mut clicked = false;
            let mut summary = |ui: &mut Ui| {
                ovenling_ui::shortcut_controls(ui, |ui| {
                    let mut button = |label: &str| {
                        clicked |= ui
                            .add(
                                Button::new(label)
                                    .min_size(vec2(52., HEIGHT))
                                    .selected(selected),
                            )
                            .on_hover_text(format!("Edit shortcuts for {}", action.label))
                            .clicked();
                    };
                    if keys.is_empty() {
                        button("Unbound");
                    }
                    // Lay out from the trailing edge while keeping the displayed order.
                    for chord in keys.iter().rev() {
                        button(&label(chord));
                    }
                })
            };
            let width = ui.available_width();
            let buttons = if width >= 345. {
                let name_width = (width * 0.43).clamp(116., 280.);
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.;
                    ui.allocate_ui_with_layout(
                        vec2(name_width, HEIGHT),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_min_width(name_width);
                            ui.add(egui::Label::new(action.label).wrap());
                        },
                    );
                    ui.allocate_ui_with_layout(
                        vec2(width - name_width - 12., HEIGHT),
                        egui::Layout::top_down(egui::Align::Min),
                        summary,
                    )
                    .inner
                })
                .inner
            } else {
                ui.label(action.label);
                summary(ui)
            };
            if clicked {
                self.close();
                if !selected {
                    self.open = Some(action.name);
                }
            }
            if self.open != Some(action.name) {
                return None;
            }
            if !ui.is_rect_visible(buttons.rect) || !ui.is_enabled() {
                self.close();
                return None;
            }
            let mut result = self.finish_recording(ui.ctx(), action, keys, check);
            let mut open = true;
            let width = (ui.ctx().content_rect().width() - 32.).clamp(210., 372.);
            let frame = egui::Frame::popup(ui.style())
                .inner_margin(16)
                .corner_radius(9);
            egui::Popup::from_response(&buttons)
                .id(ui.make_persistent_id("shortcut-editor"))
                .align(egui::emath::RectAlign::RIGHT_START)
                .align_alternatives(&[
                    egui::emath::RectAlign::LEFT_START,
                    egui::emath::RectAlign::BOTTOM_END,
                    egui::emath::RectAlign::TOP_END,
                    egui::emath::RectAlign::BOTTOM_START,
                    egui::emath::RectAlign::TOP_START,
                ])
                .gap(10.)
                .width(width)
                .frame(frame)
                .open_bool(&mut open)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    ui.set_width(width - 34.);
                    ui.spacing_mut().item_spacing = vec2(8., 8.);
                    ui.spacing_mut().button_padding = vec2(9., 5.);
                    ui.spacing_mut().interact_size.y = HEIGHT;
                    ui.heading(action.label);
                    ui.add_space(6.);
                    // Keep the action strip visible on small windows and allow
                    // long conflict descriptions or key lists to scroll.
                    let height = (ui.ctx().content_rect().height() - 162.).clamp(88., 330.);
                    egui::ScrollArea::vertical()
                        .max_height(height)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            if keys.is_empty() {
                                ui.weak("No shortcuts assigned");
                            } else {
                                ovenling_ui::shortcut_controls(ui, |ui| {
                                    for (index, key) in keys.iter().enumerate().rev() {
                                        let replacing = self.replacement == Some(index);
                                        let (select, remove) = chip(ui, key, replacing);
                                        if select.clicked() {
                                            self.stop();
                                            self.replacement = (!replacing).then_some(index);
                                        }
                                        if remove.clicked() {
                                            self.stop();
                                            let mut changed = keys.to_vec();
                                            changed.remove(index);
                                            result = Some(Edit::Set(changed));
                                        }
                                    }
                                });
                            }
                            if let Some((chord, _)) = &self.checking {
                                ui.horizontal_wrapped(|ui| {
                                    ui.spinner();
                                    ui.label(format!("Checking {chord}…"));
                                });
                            } else if self.recording {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label("Press a shortcut…\nEsc to cancel");
                                    if ui.button("Cancel").clicked() {
                                        self.stop();
                                    }
                                });
                            } else {
                                let label = if self.replacement.is_some() {
                                    "Record replacement"
                                } else {
                                    "Record shortcut"
                                };
                                let button =
                                    ui.add_sized([ui.available_width(), 40.], Button::new(label));
                                if clicked {
                                    button.request_focus();
                                }
                                if button.clicked() {
                                    self.recording = true;
                                    self.conflicts = ovenling_hotkeys::Recording::start();
                                    ui.ctx().request_repaint();
                                    self.error = None;
                                    button.surrender_focus();
                                }
                            }
                            if let Some(error) = &self.error {
                                conflict(ui, error);
                            }
                        });
                    ui.separator();
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .button("Unbind")
                            .on_hover_text("Disable all shortcuts for this action")
                            .clicked()
                        {
                            self.stop();
                            result = Some(Edit::Set(vec![]));
                        }
                        if ui
                            .button("Restore")
                            .on_hover_text("Use inherited shortcuts")
                            .clicked()
                        {
                            self.stop();
                            result = Some(Edit::Restore);
                        }
                        if ui
                            .add(
                                Button::new("Done")
                                    .selected(true)
                                    .min_size(vec2(64., HEIGHT)),
                            )
                            .clicked()
                        {
                            ui.close();
                        }
                    });
                });
            if !open {
                self.close();
            }
            result
        })
        .inner
    }
}

// Use the settings host's style without forcing a second egui version or
// an application UI dependency on users of the standalone recorder.
const HEIGHT: f32 = 32.;

fn conflict(ui: &mut Ui, message: &str) {
    let color = ui.visuals().error_fg_color;
    egui::Frame::new()
        .fill(color.gamma_multiply(if ui.visuals().dark_mode { 0.13 } else { 0.08 }))
        .inner_margin(egui::Margin::symmetric(10, 7))
        .corner_radius(6)
        .show(ui, |ui| {
            ui.set_width(ui.available_width().max(1.));
            ui.add(egui::Label::new(RichText::new(message).color(color)).wrap());
        });
}

/// Keep replacement and removal separate keyboard targets on one keycap.
fn chip(ui: &mut Ui, key: &KeyChord, replacing: bool) -> (egui::Response, egui::Response) {
    let text = label(key);
    let width = ui.max_rect().width();
    let galley = ui.painter().layout(
        text.clone(),
        egui::TextStyle::Button.resolve(ui.style()),
        ui.visuals().text_color(),
        (width - 58.).max(32.),
    );
    let size = vec2(
        (galley.size().x + 24.).max(52.) + 34.,
        (galley.size().y + 10.).max(HEIGHT),
    );
    ui.allocate_ui_with_layout(
        size,
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 0.;
            let left = egui::CornerRadius {
                nw: 6,
                sw: 6,
                ne: 0,
                se: 0,
            };
            let right = egui::CornerRadius {
                nw: 0,
                sw: 0,
                ne: 6,
                se: 6,
            };
            let select = ui
                .add_sized(
                    [size.x - 34., size.y],
                    Button::new(text)
                        .selected(replacing)
                        .corner_radius(left)
                        .wrap(),
                )
                .on_hover_text(if replacing {
                    "Deselect to add a shortcut"
                } else {
                    "Select to replace this shortcut"
                });
            let remove = ui
                .add_sized([34., size.y], Button::new("×").corner_radius(right))
                .on_hover_text(format!("Remove {key}"));
            // egui 0.37 renamed WidgetType to Role. Older hosts still use WidgetType.
            #[allow(deprecated)]
            remove.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::Button,
                    remove.enabled(),
                    format!("Remove {key}"),
                )
            });
            (select, remove)
        },
    )
    .inner
}

fn label(key: &KeyChord) -> String {
    key.to_string().replace('+', " + ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key: Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            modifiers,
            physical_key: None,
            pressed: true,
            repeat: false,
        }
    }
    #[test]
    fn escape_cancels_without_replacing_or_closing() {
        let mut r = Recorder {
            recording: true,
            ..Default::default()
        };
        let mut events = vec![key(Key::Escape, Modifiers::NONE)];
        r.capture(&mut events);
        assert!(events.is_empty());
        assert!(!r.recording);
        assert!(r.pending.is_none());
    }
    #[test]
    fn native_names_preserve_modifiers_and_reject_unknown_triggers() {
        for (name, expected) in [
            (" ", "Ctrl+Space"),
            ("ArrowLeft", "Ctrl+Left"),
            ("AudioVolumeUp", "Ctrl+AudioRaiseVolume"),
            ("PrintScreen", "Ctrl+PrintScreen"),
            ("+", "Ctrl+Plus"),
        ] {
            let mut r = Recorder {
                recording: true,
                ..Default::default()
            };
            r.record_name("Shift", Modifiers::SHIFT);
            assert!(r.recording && r.error.is_none());
            r.record_name("UnknownKey", Modifiers::CTRL);
            assert!(r.recording && r.error.is_some());
            r.record_name(name, Modifiers::CTRL);
            assert_eq!(r.pending.unwrap().to_string(), expected);
        }
    }

    #[test]
    fn ordinary_typing_and_repeat_are_not_global_shortcuts() {
        let mut r = Recorder {
            recording: true,
            ..Default::default()
        };
        let mut repeat = key(Key::F6, Modifiers::NONE);
        if let Event::Key { repeat, .. } = &mut repeat {
            *repeat = true;
        }
        let mut events = vec![
            key(Key::A, Modifiers::NONE),
            repeat,
            Event::Text("a".into()),
        ];
        r.capture(&mut events);
        assert!(events.is_empty());
        assert!(r.pending.is_none());
        assert!(r.recording);
    }
    #[test]
    fn recording_must_be_explicit_and_consumes_accelerators() {
        let mut r = Recorder::default();
        let mut events = vec![key(Key::S, Modifiers::CTRL)];
        r.capture(&mut events);
        assert_eq!(events.len(), 1);
        r.recording = true;
        r.capture(&mut events);
        assert!(events.is_empty());
        assert_eq!(r.pending.unwrap().to_string(), "Ctrl+S");
    }
}
