//! Ctrl-Tab in document strips (`TabStyle::Strip`).

use std::collections::HashMap;

use nd_components::{TabChanged, TabStripProps, TabStyle};
use nd_core::{NodeId, WindowId};
use nd_theme::Preset;
use nd_ui::{Keystroke, Modality, OverlayProps};

use crate::backend::{GpuiBackend, Node};
use crate::gestures::{hidden, in_hidden};

impl GpuiBackend {
    /// Ctrl-Tab and Ctrl-Shift-Tab select the next tab and the one before in the document strip
    /// `focused` is under, around its ends. For a key nothing else took. Adwaita's strips take
    /// Ctrl-Page Up/Down too, as AdwTabView's do; the macOS look's take none, as AppKit leaves the
    /// key to window tabs.
    pub(crate) fn strip_key(&self, window: WindowId, focused: NodeId, keystroke: &Keystroke) -> bool {
        let Some(step) = tab_step(keystroke) else { return false };
        let state = self.state.borrow();
        match state.theme.window_theme(window).preset {
            Preset::MacOs => return false,
            Preset::Fluent if keystroke.key != "tab" => return false,
            _ => {}
        }
        let Some(id) = strip_in_scope(&state.nodes, focused) else { return false };
        let Some(props) = strip_props(&state.nodes, id) else { return false };
        let Some(at) = props.selected_index() else { return false };
        let next = (at as isize + step).rem_euclid(props.tabs.len() as isize) as usize;
        state.events.emitter(id).emit(TabChanged { id: props.tabs[next].id.clone() });
        true
    }
}

/// The tab a key moves to from the selected one: Ctrl-Tab and Ctrl-Page Down the next,
/// Ctrl-Shift-Tab and Ctrl-Page Up the one before. With Shift the Page keys select nothing:
/// AdwTabView moves the tab with them.
pub(crate) fn tab_step(keystroke: &Keystroke) -> Option<isize> {
    let m = &keystroke.modifiers;
    if !m.control || m.alt || m.platform {
        return None;
    }
    match keystroke.key.as_str() {
        "tab" if m.shift => Some(-1),
        "tab" => Some(1),
        "pageup" if !m.shift => Some(-1),
        "pagedown" if !m.shift => Some(1),
        _ => None,
    }
}

fn is_strip(nodes: &HashMap<NodeId, Node>, id: NodeId) -> bool {
    let props = nodes.get(&id).and_then(|n| n.props.downcast_ref::<TabStripProps>());
    props.is_some_and(|p| p.presentation == TabStyle::Strip)
}

/// A document strip with a tab to move to.
fn strip_props(nodes: &HashMap<NodeId, Node>, id: NodeId) -> Option<&TabStripProps> {
    let props = nodes.get(&id)?.props.downcast_ref::<TabStripProps>()?;
    (props.presentation == TabStyle::Strip && props.enabled && props.tabs.len() > 1).then_some(props)
}

/// The document strip whose tabs hold `focused`: the nearest shown one that has it, or that has
/// a container in common with it, short of the overlay it is in. A container of two strips says
/// nothing about which is meant, so there is none then.
fn strip_in_scope(nodes: &HashMap<NodeId, Node>, focused: NodeId) -> Option<NodeId> {
    let mut at = focused;
    loop {
        let node = nodes.get(&at)?;
        // A page hidden with the focus in it keeps the focus.
        if !in_hidden(nodes, at) {
            if strip_props(nodes, at).is_some() {
                return Some(at);
            }
            let shown = |id: &NodeId| nodes.get(id).is_some_and(|n| !hidden(n));
            let mut strips = node.children.iter().copied().filter(|id| is_strip(nodes, *id) && shown(id));
            if let Some(strip) = strips.next() {
                if strips.next().is_some() {
                    return None;
                }
                if strip_props(nodes, strip).is_some() {
                    return Some(strip);
                }
            }
        }
        if node.props.downcast_ref::<OverlayProps>().is_some_and(|o| o.modality != Modality::Passive) {
            return None;
        }
        at = node.parent?;
    }
}
