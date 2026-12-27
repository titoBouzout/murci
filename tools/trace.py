"""Say what a window hears of its keys, to find what is lost now and then. Temporary."""
import pathlib
V = pathlib.Path("vendor/winit/src/platform_impl/macos/view.rs")
W = pathlib.Path("vendor/winit/src/platform_impl/macos/window_delegate.rs")
def put(path, after, line):
    text = path.read_text()
    assert text.count(after) == 1, (after, text.count(after))
    path.write_text(text.replace(after, after + "\n" + line))
put(V, '            trace_scope!("keyDown:");', '            eprintln!("TRACE key {:?} allowed {} state {:?}", unsafe { event.characters() }.map(|s| s.to_string()), self.ivars().ime_allowed.get(), self.ivars().ime_state.get());')
put(V, '            *self.ivars().marked_text.borrow_mut() = marked_text;', '            eprintln!("TRACE marked {string}");')
put(V, '            self.ivars().inserted.borrow_mut().push_str(&string);', '            eprintln!("TRACE inserted {string}");')
put(V, '        self.ivars().ime_allowed.set(ime_allowed);', '        eprintln!("TRACE allowed {ime_allowed}");')
put(V, '            trace_scope!("unmarkText");', '            eprintln!("TRACE unmark");')
put(W, '            trace_scope!("windowDidBecomeKey:");', '            eprintln!("TRACE key window");')
put(W, '            trace_scope!("windowDidResignKey:");', '            eprintln!("TRACE no key window");')
