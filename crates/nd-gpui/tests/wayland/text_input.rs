//! What an input method does to the text of a field that leaves the counting to GPUI, on gpui-pre and on gpui-fast.
//! nd's own fields have theirs in nd-backend-gpui.
#![cfg(target_os = "linux")]

use wayland_protocols::wp::text_input::zv3::server::zwp_text_input_v3::ZwpTextInputV3;

#[allow(dead_code)]
mod compositor;
#[allow(dead_code)]
mod harness;

use std::ops::Range;
use std::time::Duration;

use compositor::Compositor;
use harness::{app, sleep, until};
use nd_gpui::gpui::{
    AppContext as _, AsyncApp, Bounds, Context, ElementInputHandler, EntityInputHandler, FocusHandle,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Point, Render, Styled as _, UTF16Selection,
    Window, WindowHandle, WindowOptions, canvas, div, point, px,
};

/// A field that counts in UTF-16, as every handler does.
struct Field {
    text: Vec<u16>,
    selected: Range<usize>,
    marked: Option<Range<usize>>,
    /// The most it takes, in units.
    room: usize,
    focus: FocusHandle,
}

impl Field {
    fn put(&mut self, range: Option<Range<usize>>, text: &str) -> Range<usize> {
        let range = range.or(self.marked.take()).unwrap_or(self.selected.clone());
        let others = self.text.len() - range.len();
        let text: Vec<u16> = text.encode_utf16().take(self.room - others.min(self.room)).collect();
        let end = range.start + text.len();
        self.text.splice(range.clone(), text);
        self.selected = end..end;
        self.marked = None;
        range.start..end
    }

    fn text(&self) -> String {
        String::from_utf16(&self.text).expect("no half characters")
    }
}

impl EntityInputHandler for Field {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let end = range.end.min(self.text.len());
        Some(String::from_utf16_lossy(&self.text[range.start.min(end)..end]))
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: self.selected.clone(), reversed: false })
    }

    fn set_selected_text_range(&mut self, range: Range<usize>, _: &mut Window, _: &mut Context<Self>) {
        self.selected = range;
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.clone()
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked = None;
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        self.put(range, text);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        let marked = self.put(range, text);
        self.marked = (!marked.is_empty()).then_some(marked);
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(Bounds { origin: bounds.origin + point(px(10. * range.end as f32), px(0.)), ..bounds })
    }

    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }
}

impl Render for Field {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (field, focus) = (cx.entity(), self.focus.clone());
        div().size_full().track_focus(&self.focus).child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, cx| {
                    window.handle_input(&focus, ElementInputHandler::new(bounds, field), cx);
                },
            )
            .size_full(),
        )
    }
}

async fn open(compositor: &Compositor, cx: &mut AsyncApp) -> WindowHandle<Field> {
    let window = cx
        .update(|cx| {
            cx.open_window(WindowOptions::default(), |window, cx| {
                let focus = cx.focus_handle();
                window.focus(&focus, cx);
                cx.new(|_| Field { text: Vec::new(), selected: 0..0, marked: None, room: 100, focus })
            })
        })
        .expect("a window");
    until(cx, "a picture and a text input", || compositor.pictures() > 0 && compositor.takes_text()).await;
    compositor.focus();
    until(cx, "the input method", || compositor.enabled() > 0).await;
    window
}

#[test]
fn an_input_method_takes_text_back() {
    app("an_input_method_takes_text_back", async |compositor, cx| {
        compositor.add_keyboard();
        let window = open(&compositor, cx).await;

        let reader = cx.clone();
        let has = async |text: &str| {
            let mut cx = reader.clone();
            until(&reader, text, || window.update(&mut cx, |field, _, _| field.text() == text).expect("the window"))
                .await;
        };
        compositor.compose(|input| input.commit_string(Some("né🔥❤️".into())));
        has("né🔥❤️").await;
        // The heart is two characters of three bytes, the fire one of four.
        compositor.compose(|input| input.delete_surrounding_text(6, 0));
        has("né🔥").await;
        // Whatever comes first, the deletion is done first.
        compositor.compose(|input| {
            input.commit_string(Some("xy".into()));
            input.delete_surrounding_text(4, 0);
        });
        has("néxy").await;
        // Around what is being composed, which goes too.
        compositor.compose(|input| input.preedit_string(Some("composed".into()), 0, 0));
        has("néxycomposed").await;
        compositor.compose(|input| input.delete_surrounding_text(2, 0));
        has("né").await;
        // Half a character stays.
        compositor.compose(|input| {
            input.delete_surrounding_text(1, 0);
            input.commit_string(Some("!!".into()));
        });
        has("né!!").await;

        window.update(cx, |field, _, _| field.selected = 1..1).expect("the window");
        compositor.compose(|input| input.delete_surrounding_text(1, 3));
        has("!").await;

        // A selection stays, until something is written over it.
        let holds = |text: &str, selected: Range<usize>| {
            let set = move |field: &mut Field| {
                field.text = text.encode_utf16().collect();
                field.selected = selected;
            };
            window.update(&mut reader.clone(), |field, _, _| set(field)).expect("the window");
        };
        holds("aé🔥d", 1..4);
        compositor.compose(|input| input.delete_surrounding_text(1, 1));
        has("é🔥").await;
        window.update(cx, |field, _, _| assert_eq!(field.selected, 0..3)).expect("the window");
        holds("abcd", 1..3);
        compositor.compose(|input| {
            input.delete_surrounding_text(1, 0);
            input.commit_string(Some("XY".into()));
        });
        has("XYd").await;
        holds("abcd", 1..3);
        compositor.compose(|input| {
            input.delete_surrounding_text(1, 0);
            input.preedit_string(Some("pq".into()), 2, 2);
        });
        has("pqd").await;
        compositor.compose(|_| {});
        has("d").await;

        // A field that shortens what is written has its caret where it says.
        holds("abcdef", 2..4);
        window.update(cx, |field, _, _| field.room = 4).expect("the window");
        compositor.compose(|input| input.delete_surrounding_text(1, 0));
        has("acef").await;
        window
            .update(cx, |field, _, _| {
                assert_eq!(field.selected, 2..2);
                field.room = 100;
            })
            .expect("the window");
        holds("!", 0..0);

        // A dead key shows what it waits with, and the answer to a commit leaves that.
        window
            .update(cx, |field, _, _| {
                let marked = field.put(None, "´");
                field.marked = Some(marked);
            })
            .expect("the window");
        compositor.compose(|_| {});
        sleep(cx, Duration::from_millis(100)).await;
        has("´!").await;
        compositor.compose(|input| input.preedit_string(Some("e".into()), 0, 0));
        has("e!").await;
        compositor.compose(|_| {});
        has("!").await;
    });
}

/// State goes out with a commit, which an input method that is behind has to hear of first.
#[test]
fn an_input_method_that_is_behind_gets_no_state() {
    app("an_input_method_that_is_behind_gets_no_state", async |compositor, cx| {
        compositor.add_keyboard();
        let window = open(&compositor, cx).await;
        let shows = async |text: &str, cx: &mut AsyncApp| {
            let reader = cx.clone();
            until(&reader, text, || window.update(cx, |field, _, _| field.text() == text).expect("the window")).await;
            sleep(&reader, Duration::from_millis(100)).await;
        };
        // What is composed begins further on each time, and its place goes to the input method.
        let writes = |input: &ZwpTextInputV3| {
            input.commit_string(Some("yy".into()));
            input.preedit_string(Some("x".into()), 1, 1);
        };
        compositor.compose(writes);
        shows("yyx", cx).await;
        let commits = compositor.text_commits();
        for text in ["yyyyx", "yyyyyyx"] {
            compositor.compose_behind(1, writes);
            shows(text, cx).await;
            assert_eq!(compositor.text_commits(), commits, "{text}");
        }
        compositor.compose(writes);
        shows("yyyyyyyyx", cx).await;
        assert_eq!(compositor.text_commits(), commits + 1);
    });
}
