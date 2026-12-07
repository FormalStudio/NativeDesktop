//! Screens whose content is one scroll view. A column (a pane's, a tab page's) or the window's
//! root whose content is a form, list, source list or scroll view filling it hands that scroll
//! view the whole screen, as a table view controller does: it spans the screen under the bars,
//! insets its content by them itself, and is the controller's tracked scroll view, so a large
//! title collapses and the bars' scroll edge effect follows it. A form's title then goes to the
//! bar above it.

use objc2::Message;
use objc2::rc::Retained;
use objc2_core_foundation::CGRect;
use objc2_foundation::NSString;
use objc2_ui_kit::{NSDirectionalRectEdge, UIEdgeInsets, UIScrollView, UIView, UIViewController};

use super::{Native, State, lists};
use crate::scaffold::NdColumnView;
use crate::views::NdRootView;
use nd_core::{NodeId, WindowId};

enum Host {
    Column(Retained<NdColumnView>),
    Root(Retained<NdRootView>),
}

impl Host {
    fn scroller(&self) -> Option<Retained<UIScrollView>> {
        match self {
            Host::Column(c) => c.scroller(),
            Host::Root(r) => r.scroller(),
        }
    }

    fn set_scroller(&self, scroller: Option<Retained<UIScrollView>>) {
        match self {
            Host::Column(c) => c.set_scroller(scroller),
            Host::Root(r) => r.set_scroller(scroller),
        }
    }

    /// The view the content fills, and the insets nd may have laid it out inside.
    fn area(&self) -> (Retained<UIView>, UIEdgeInsets) {
        match self {
            Host::Column(c) => {
                let view: &UIView = c;
                (view.retain(), c.safeAreaInsets())
            }
            Host::Root(r) => {
                let content: &UIView = r.content();
                (content.retain(), UIEdgeInsets { top: 0., left: 0., bottom: 0., right: 0. })
            }
        }
    }
}

struct Screen {
    /// The layout boundary at the top of the screen's content.
    node: NodeId,
    controller: Retained<UIViewController>,
    host: Host,
    /// A tab's column, whose bar takes only the toolbar in its own page.
    tab: bool,
}

/// `frame` covers `bounds`, or `bounds` inside `insets`, edge by edge.
fn fills(frame: CGRect, bounds: CGRect, insets: UIEdgeInsets) -> bool {
    if bounds.size.width <= 0. || bounds.size.height <= 0. {
        return false;
    }
    let near = |a: f64, b: f64, inset: f64| (a - b).abs() < 0.5 || (a - b - inset).abs() < 0.5;
    let (x, y) = (bounds.origin.x, bounds.origin.y);
    let (right, bottom) = (x + bounds.size.width, y + bounds.size.height);
    near(frame.origin.x, x, insets.left)
        && near(frame.origin.y, y, insets.top)
        && near(right, frame.origin.x + frame.size.width, insets.right)
        && near(bottom, frame.origin.y + frame.size.height, insets.bottom)
}

impl State {
    /// The scroll view a node is, if it is one.
    fn scroll_view(&self, node: NodeId) -> Option<Retained<UIScrollView>> {
        match self.nodes.get(&node)? {
            native @ (Native::Form(_) | Native::List(_) | Native::SourceTree(_)) => {
                lists::view(native).and_then(|v| v.downcast_ref::<UIScrollView>()).map(|s| s.retain())
            }
            Native::Layer(_) => self.scrolls.get(&node).map(|s| s.scroll.clone()),
            _ => None,
        }
    }

    /// The scroll view under `node` that is its content: down a chain of single visible
    /// children, filling `within` (or `within` inside `insets`, as nd laid it out before).
    fn filling_scroller(
        &self,
        node: NodeId,
        within: &UIView,
        insets: UIEdgeInsets,
    ) -> Option<(NodeId, Retained<UIScrollView>)> {
        let mut at = node;
        loop {
            if let Some(scroll) = self.scroll_view(at) {
                let frame = scroll.superview()?.convertRect_toView(scroll.frame(), Some(within));
                return fills(frame, within.bounds(), insets).then_some((at, scroll));
            }
            // Another screen's content, or the screens themselves.
            if at != node
                && matches!(self.nodes.get(&at), Some(Native::Scaffold(_) | Native::Pane(_) | Native::Tabs(_)))
            {
                return None;
            }
            let parent = at;
            let mut shown = self.parents.iter().filter(|(_, p)| **p == parent).map(|(n, _)| *n).filter(|n| {
                self.nodes.get(n).is_some_and(|c| {
                    !matches!(c, Native::Toasts(_) | Native::Palette(_)) && c.view().is_some_and(|v| !v.isHidden())
                })
            });
            let only = shown.next()?;
            if shown.next().is_some() {
                return None;
            }
            at = only;
        }
    }

    fn screens(&self, window: WindowId) -> Vec<Screen> {
        let mut screens = Vec::new();
        let mut columns = false;
        for (id, native) in &self.nodes {
            if self.node_window.get(id) != Some(&window) {
                continue;
            }
            match native {
                Native::Pane(p) => {
                    columns = true;
                    if let Some(c) = &p.column {
                        screens.push(Screen {
                            node: *id,
                            controller: c.controller.clone(),
                            host: Host::Column(c.view.clone()),
                            tab: false,
                        });
                    }
                }
                Native::Tabs(t) => {
                    let Some(bar) = &t.bar else { continue };
                    columns = true;
                    for page in &bar.pages {
                        let Some(column) = t.column_of(*page) else { continue };
                        let on = self.nodes.get(page).and_then(Native::view).is_some_and(|v| {
                            !v.isHidden() && v.superview().is_some_and(|s| std::ptr::eq(&*s, &**column.view))
                        });
                        if on {
                            screens.push(Screen {
                                node: *page,
                                controller: column.controller.clone(),
                                host: Host::Column(column.view.clone()),
                                tab: true,
                            });
                        }
                    }
                }
                _ => {}
            }
        }
        if !columns && let Some(record) = self.windows.get(&window) {
            let root = self.nodes.iter().find_map(|(id, n)| {
                (matches!(n, Native::Root(_)) && self.node_window.get(id) == Some(&window)).then_some(*id)
            });
            if let Some(node) = root {
                screens.push(Screen {
                    node,
                    controller: record.controller.clone(),
                    host: Host::Root(record.root.clone()),
                    tab: false,
                });
            }
        }
        screens
    }

    /// A toolbar sets the title in `screen`'s bar.
    fn toolbar_titles(&self, window: WindowId, screen: &Screen) -> bool {
        self.nodes.iter().any(|(id, n)| {
            let Native::Toolbar(t) = n else { return false };
            if self.node_window.get(id) != Some(&window) || !self.parents.contains_key(id) {
                return false;
            }
            if t.props.title.is_none() && !t.props.hide_title {
                return false;
            }
            match self.hosting_column(*id) {
                Some(column) => std::ptr::eq(&*column, &*screen.controller),
                None => !screen.tab,
            }
        })
    }

    /// Gives each screen of `window` whose content is one scroll view the whole screen, and the
    /// forms among them their bar's title. Runs at commit, once the frames are laid out.
    pub(super) fn track_scrollers(&mut self, window: WindowId) {
        let screens = self.screens(window);
        let mut relayout = false;
        let mut titled = Vec::new();
        for screen in &screens {
            let (within, insets) = screen.host.area();
            let found = self.filling_scroller(screen.node, &within, insets);
            let scroller = found.as_ref().map(|(_, s)| s.clone());
            let old = screen.host.scroller();
            let same = match (&old, &scroller) {
                (Some(a), Some(b)) => std::ptr::eq(&**a, &**b),
                (None, None) => true,
                _ => false,
            };
            if !same {
                relayout |= old.is_some() != scroller.is_some();
                screen.host.set_scroller(scroller.clone());
                screen.controller.setContentScrollView_forEdge(
                    scroller.as_deref(),
                    NSDirectionalRectEdge::Top | NSDirectionalRectEdge::Bottom,
                );
            }
            let bar = screen.controller.navigationController().is_some_and(|nav| !nav.isNavigationBarHidden());
            if let Some((node, _)) = found
                && bar
                && matches!(self.nodes.get(&node), Some(Native::Form(f)) if f.props.title.is_some())
            {
                titled.push((node, screen));
            }
        }
        let forms: Vec<NodeId> = self
            .nodes
            .iter()
            .filter(|(id, n)| matches!(n, Native::Form(_)) && self.node_window.get(id) == Some(&window))
            .map(|(id, _)| *id)
            .collect();
        let mut untitled = false;
        for form in forms {
            let on = titled.iter().any(|(n, _)| *n == form);
            if let Some(Native::Form(f)) = self.nodes.get_mut(&form) {
                untitled |= f.titled_by_bar() && !on;
                f.set_titled_by_bar(on);
            }
        }
        // A form that no longer titles its bar leaves the toolbar's or the tab's title there.
        if untitled {
            self.rebuild_bar(window);
        }
        for (node, screen) in &titled {
            if self.toolbar_titles(window, screen) {
                continue;
            }
            let Some(Native::Form(f)) = self.nodes.get(node) else { continue };
            let title = NSString::from_str(f.props.title.as_deref().unwrap_or_default());
            let item = screen.controller.navigationItem();
            if item.title().is_none_or(|t| t != title) {
                item.setTitle(Some(&title));
            }
        }
        if relayout {
            (self.pane_hook(window))();
        }
    }
}
