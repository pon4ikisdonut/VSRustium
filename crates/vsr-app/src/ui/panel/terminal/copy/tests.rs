use super::*;

const CTRL: Modifiers = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
const SHIFTED: Modifiers = Modifiers { shift: true, ..CTRL };

fn key(key: Key, pressed: bool, modifiers: Modifiers) -> Event {
    Event::Key { key, physical_key: Some(key), pressed, modifiers, repeat: false }
}

fn release(keycode: Key) -> Event {
    key(keycode, false, Modifiers::NONE)
}

fn shortcut(platform: Platform) -> Shortcut {
    Shortcut { platform, terminal: TerminalId(1), pass: 0, last_copy: 0., release: None }
}

#[test]
fn copy_selection_and_interrupt_follow_platform_conventions() {
    let copy = Action::Copy { clear: false };
    let mut windows = shortcut(Platform::Windows);
    assert_eq!(windows.route(&Event::Copy, CTRL, true), Action::Copy { clear: true });
    // The selection was cleared but the same key is still held down.
    assert_eq!(windows.route(&Event::Copy, CTRL, false), Action::Ignore);
    assert_eq!(windows.route(&release(Key::C), Modifiers::NONE, false), Action::Ignore);
    assert_eq!(windows.route(&Event::Copy, SHIFTED, true), copy);

    let mut linux = shortcut(Platform::Other);
    assert_eq!(linux.route(&Event::Copy, SHIFTED, true), copy);
    assert_eq!(linux.route(&release(Key::C), CTRL, true), Action::Ignore);
    assert_eq!(linux.route(&Event::Copy, CTRL, true), Action::Ignore);
    assert_eq!(linux.route(&release(Key::C), Modifiers::NONE, true), Action::Interrupt);

    let mut mac = shortcut(Platform::Mac);
    let cmd = Modifiers { command: true, mac_cmd: true, ..Modifiers::NONE };
    assert_eq!(mac.route(&Event::Copy, cmd, true), copy);
    assert_eq!(mac.route(&key(Key::C, true, cmd), cmd, true), copy);
    let physical = key(Key::C, true, Modifiers::CTRL);
    assert_eq!(mac.route(&physical, Modifiers::CTRL, true), Action::Interrupt);
    assert_eq!(mac.route(&release(Key::C), Modifiers::NONE, true), Action::Ignore);
}

#[test]
fn ambiguous_copy_never_interrupts_without_matching_press_and_release() {
    for platform in [Platform::Other, Platform::Windows] {
        let mut keys = shortcut(platform);
        for modifiers in [Modifiers::NONE, SHIFTED, Modifiers { alt: true, ..CTRL }] {
            assert_ne!(keys.route(&Event::Copy, modifiers, false), Action::Interrupt);
            assert_eq!(keys.route(&release(Key::C), CTRL, false), Action::Ignore);
        }
        for other in [
            release(Key::Insert),
            release(Key::Copy),
            key(Key::C, true, Modifiers::NONE),
            Event::WindowFocused(false),
            Event::Paste("abc".into()),
        ] {
            assert_eq!(keys.route(&Event::Copy, CTRL, false), Action::Ignore);
            assert_ne!(keys.route(&other, Modifiers::NONE, false), Action::Interrupt);
            assert_eq!(keys.route(&release(Key::C), CTRL, false), Action::Ignore);
        }
    }
}

#[test]
fn windows_split_copy_interrupts_once_only_in_the_same_focused_terminal() {
    let ctx = Context::default();
    let frame = |time, tab, modifiers, events| {
        let input = egui::RawInput { time: Some(time), modifiers, events, ..Default::default() };
        let mut bytes = Vec::new();
        let _ = ctx.run(input, |ctx| {
            let Some(id) = tab else { return };
            let mut keys = Shortcut::begin(ctx, TerminalId(id));
            keys.platform = Platform::Windows;
            ctx.input(|i| {
                for event in &i.events {
                    if let Some(data) = keys.route(event, i.modifiers, false).bytes(event, false) {
                        bytes.extend(data);
                    }
                }
            });
            keys.finish(ctx);
        });
        bytes
    };
    let press = |t| assert!(frame(t, Some(1), CTRL, vec![Event::Copy]).is_empty());
    let up = |t, id| frame(t, Some(id), Modifiers::NONE, vec![release(Key::C)]);
    press(0.);
    press(0.1);
    frame(0.2, Some(1), Modifiers::NONE, vec![]);
    assert_eq!(up(0.3, 1), [0x03]);
    assert!(up(0.4, 1).is_empty());
    press(1.);
    assert!(up(1.1, 2).is_empty());
    press(2.);
    frame(2.1, None, Modifiers::NONE, vec![]);
    assert!(up(2.2, 1).is_empty());
    press(3.);
    assert!(up(6., 1).is_empty());
    press(7.);
    assert!(frame(7.1, Some(1), CTRL, vec![release(Key::Insert)]).is_empty());
    assert!(up(7.2, 1).is_empty());
}
