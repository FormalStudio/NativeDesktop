//! A chat message's quick actions: a row of reactions in its context menu, the emoji picker, and
//! a swipe that replies.

use nd::prelude::*;

actions!(gallery_message, [Copy, MoreReactions]);

#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = gallery_message, no_json)]
pub struct React(pub SharedString);

const LINES: [&str; 3] = ["Dinner on Friday?", "Yes, eight o'clock works", "I'll book the terrace"];

pub struct MessageDemo {
    list: ListState<u32>,
    reaction: Option<SharedString>,
    replying: Option<u32>,
}

impl MessageDemo {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut list = ListState::new(cx);
        list.set_items((0..LINES.len() as u32).collect::<Vec<u32>>(), cx);
        Self { list, reaction: None, replying: None }
    }

    /// Gives `emoji`, or takes it back when it is the one already given.
    fn react(&mut self, emoji: SharedString, cx: &mut Context<Self>) {
        self.reaction = (self.reaction.as_ref() != Some(&emoji)).then_some(emoji);
        cx.notify();
    }

    /// Handles the menu's actions on `root`, the window's root element: a right-click leaves the
    /// focus where it was, which is outside this view.
    pub fn menu_actions<E: InteractiveElement>(root: E, message: &Entity<Self>) -> E {
        let (react, more) = (message.clone(), message.clone());
        root.on_action(move |e: &React, _, cx| react.update(cx, |this, cx| this.react(e.0.clone(), cx)))
            .on_action(|_: &Copy, _, cx| nd::clipboard::write_text(cx, LINES[0]))
            // docs:begin picker
            .on_action(move |_: &MoreReactions, window, cx| {
                let message = more.clone();
                emoji_picker_at_menu().open(window, cx, move |emoji, cx| {
                    if let Some(emoji) = emoji {
                        message.update(cx, |this, cx| this.react(emoji, cx));
                    }
                });
            })
        // docs:end picker
    }
}

// docs:begin menu-buttons
/// A row of quick reactions, the one already given filled, and a button for every other emoji.
fn message_menu(menu: ContextMenu, given: Option<&SharedString>) -> ContextMenu {
    let quick = [("Heart", "❤️"), ("Thumbs Up", "👍"), ("Laugh", "😂"), ("Party", "🎉")];
    let quick = quick.map(|(name, emoji)| {
        MenuButton::emoji(name, emoji, React(emoji.into())).selected(given.is_some_and(|g| g == emoji))
    });
    let more = MenuButton::icon("More Reactions", Icon::Ellipsis, MoreReactions);
    menu.buttons("Add Reaction", quick.into_iter().chain([more])).separator().item("Copy", Copy)
}
// docs:end menu-buttons

impl Render for MessageDemo {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let given = self.reaction.clone();
        let this = cx.weak_entity();
        let picked = this.clone();
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .id("message")
                            .context_menu(move |menu, _, _| message_menu(menu, given.as_ref()))
                            .child(text(LINES[0])),
                    )
                    .children(self.reaction.clone().map(|r| text(r).id("reaction")))
                    .child(button("add-reaction", "Add reaction").icon(Icon::Smile).on_click(move |_, window, cx| {
                        let this = picked.clone();
                        emoji_picker("add-reaction").open(window, cx, move |emoji, cx| {
                            if let Some(emoji) = emoji {
                                this.update(cx, |this, cx| this.react(emoji, cx));
                            }
                        });
                    })),
            )
            // docs:begin swipe-to-act
            .child(
                list("messages", &self.list, |line: u32, _, _| {
                    div().h(px(40.)).px_3().child(text(LINES[line as usize]))
                })
                .row_actions(move |line: u32, _| {
                    let this = this.clone();
                    let reply = move |_: &mut Window, cx: &mut App| {
                        this.update(cx, |this, cx| {
                            this.replying = Some(line);
                            cx.notify();
                        });
                    };
                    RowActions::new().swipe_to_act(px(64.)).leading(row_action("Reply").icon("reply").on_invoke(reply))
                })
                .h(px(120.))
                .w(px(320.)),
            )
            // docs:end swipe-to-act
            .children(self.replying.map(|line| text(format!("Replying to “{}”", LINES[line as usize]))))
    }
}
