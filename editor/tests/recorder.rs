//! Exercise the actual egui interaction without opening a native display.
use egui::{
    Context, Event, Id, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Ui, UiBuilder, vec2,
};
use ovenling_hotkeys::{KeyChord, settings::Action};
use ovenling_shortcut_editor::{Edit, Recorder};

const ACTION: Action = Action {
    name: "show",
    label: "Open menu",
    default: &[],
};

#[derive(Default)]
struct Form {
    ctx: Context,
    compact: bool,
    row_width: Option<f32>,
    recorder: Recorder,
    keys: Vec<KeyChord>,
    labels: std::collections::BTreeMap<String, Pos2>,
}

impl Form {
    fn frame(&mut self, events: Vec<Event>) -> Option<Edit> {
        let screen = Rect::from_min_size(
            Pos2::ZERO,
            if self.compact {
                vec2(380., 320.)
            } else {
                vec2(810., 530.)
            },
        );
        self.ctx.begin_pass(RawInput {
            screen_rect: Some(screen),
            events,
            focused: true,
            ..RawInput::default()
        });
        self.recorder.input(&self.ctx);
        let mut ui = Ui::new(
            self.ctx.clone(),
            Id::NULL.with("shortcuts"),
            UiBuilder::new().max_rect(screen),
        );
        if let Some(width) = self.row_width {
            ui.set_width(width);
        }
        let edit = self.recorder.row(&mut ui, ACTION, &self.keys, |key| {
            if key.to_string() == "F9" {
                Err("F9 is already in use.".into())
            } else {
                Ok(ovenling_hotkeys::ShortcutCheck::owned())
            }
        });
        drop(ui);
        let mut out = self.ctx.end_pass();
        out.textures_delta.clear();
        self.labels.clear();
        for shape in out.shapes {
            if let egui::Shape::Text(label) = shape.shape {
                self.labels.insert(
                    label.galley.text().to_owned(),
                    label.pos + label.galley.rect.center().to_vec2(),
                );
            }
        }
        if let Some(Edit::Set(keys)) = &edit {
            self.keys.clone_from(keys);
        }
        edit
    }

    fn click(&mut self, label: &str) -> Option<Edit> {
        let pos = *self
            .labels
            .get(label)
            .unwrap_or_else(|| panic!("Missing {label} in {:?}", self.labels));
        self.frame(vec![Event::PointerMoved(pos)]);
        let button = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        self.frame(vec![button(true)]);
        let edit = self.frame(vec![button(false)]);
        self.frame(vec![]);
        self.frame(vec![]);
        edit
    }

    fn press(&mut self, key: Key) -> Option<Edit> {
        let event = |pressed| Event::Key {
            key,
            pressed,
            physical_key: None,
            modifiers: Modifiers::NONE,
            repeat: false,
        };
        let edit = self.frame(vec![event(true)]);
        self.frame(vec![event(false)]);
        self.frame(vec![]);
        edit
    }
}

#[test]
fn unbound_opens_idle_and_only_an_explicit_record_changes_the_binding() {
    let mut panel = Form::default();
    panel.frame(vec![]);
    panel.click("Unbound");
    assert!(panel.recorder.is_open());
    assert!(!panel.recorder.recording());
    assert_eq!(panel.press(Key::F6), None);
    panel.click("Record shortcut");
    assert!(panel.recorder.recording());
    assert_eq!(
        panel.press(Key::F7),
        Some(Edit::Set(vec!["F7".parse().unwrap()]))
    );
    assert!(!panel.recorder.recording());
    panel.click("Record shortcut");
    assert!(panel.recorder.recording());
    assert_eq!(panel.press(Key::Escape), None);
    assert!(panel.recorder.is_open() && !panel.recorder.recording());
    assert_eq!(panel.keys[0].to_string(), "F7");
    panel.press(Key::Escape);
    assert!(!panel.recorder.is_open());
}

#[test]
fn replace_and_remove_preserve_the_other_keys_and_restore_is_distinct_from_unbind() {
    let f6: KeyChord = "F6".parse().unwrap();
    let f7: KeyChord = "F7".parse().unwrap();
    let mut panel = Form {
        keys: vec![f6, f7.clone()],
        ..Form::default()
    };
    panel.frame(vec![]);
    panel.click("F6");
    panel.click("F6");
    panel.click("Record replacement");
    panel.press(Key::Escape);
    assert_eq!(panel.keys[0].to_string(), "F6");
    assert_eq!(panel.keys[1], f7);
    panel.click("F6");
    panel.click("Record replacement");
    panel.press(Key::F8);
    assert_eq!(panel.keys, vec!["F8".parse().unwrap(), f7]);
    assert!(matches!(panel.click("×"), Some(Edit::Set(keys)) if keys.len() == 1));
    assert_eq!(panel.click("Unbind"), Some(Edit::Set(Vec::new())));
    assert_eq!(panel.click("Restore"), Some(Edit::Restore));
    panel.click("Done");
    assert!(!panel.recorder.is_open());
}

#[test]
fn a_conflict_is_visible_inside_the_popup_and_preserves_the_replacement() {
    let mut panel = Form {
        keys: vec!["F6".parse().unwrap(), "F7".parse().unwrap()],
        ..Form::default()
    };
    panel.frame(vec![]);
    panel.click("F6");
    panel.click("F6");
    panel.click("Record replacement");
    assert_eq!(panel.press(Key::F9), None);
    assert!(panel.labels.contains_key("F9 is already in use."));
    assert!(panel.recorder.is_open());
    assert_eq!(panel.keys[0].to_string(), "F6");
    panel.click("Record replacement");
    assert_eq!(panel.press(Key::F7), None);
    assert!(
        panel
            .labels
            .contains_key("F7 is already assigned to Open menu.")
    );
    assert_eq!(panel.keys.len(), 2);
    panel.click("Record replacement");
    panel.press(Key::F8);
    assert_eq!(
        panel.keys,
        vec!["F8".parse().unwrap(), "F7".parse().unwrap()]
    );
}

#[test]
fn cancel_button_keeps_the_old_chord_and_the_popup_open() {
    let mut panel = Form {
        keys: vec!["F6".parse().unwrap()],
        ..Form::default()
    };
    panel.frame(vec![]);
    panel.click("F6");
    panel.click("F6");
    panel.click("Record replacement");
    assert!(panel.recorder.recording());
    assert_eq!(panel.click("Cancel"), None);
    assert!(panel.recorder.is_open() && !panel.recorder.recording());
    assert!(panel.labels.contains_key("Record shortcut"));
    assert_eq!(panel.keys, vec!["F6".parse().unwrap()]);
}

#[test]
fn compact_conflict_and_footer_remain_reachable() {
    let mut panel = Form {
        compact: true,
        ..Form::default()
    };
    panel.frame(vec![]);
    panel.click("Unbound");
    panel.click("Record shortcut");
    panel.press(Key::F9);
    for label in ["F9 is already in use.", "Unbind", "Restore", "Done"] {
        let pos = panel.labels[label];
        assert!(
            Rect::from_min_size(Pos2::ZERO, vec2(380., 320.)).contains(pos),
            "{label} at {pos:?}"
        );
    }
    panel.click("Done");
    assert!(!panel.recorder.is_open());
}

#[test]
fn bindings_end_at_the_right_edge_in_both_layouts() {
    for width in [300., 810.] {
        let mut panel = Form {
            row_width: Some(width),
            keys: vec!["F6".parse().unwrap(), "F7".parse().unwrap()],
            ..Default::default()
        };
        panel.frame(vec![]);
        assert!(panel.labels["Open menu"].x < 100.);
        assert!(panel.labels["F6"].x < panel.labels["F7"].x);
        // F7 is centered in the trailing 52-point button.
        assert!((panel.labels["F7"].x - (width - 26.)).abs() < 1.);
        panel.keys.clear();
        panel.frame(vec![]);
        assert!(panel.labels["Unbound"].x > width - 50.);
    }
}
