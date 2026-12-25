//! O que a cascata lê da thread em que roda (foco, `:hover`, contêineres,
//! mídia…), para levar às outras que ajudam nela.

use rush_dom::NodeId;
use rush_gfx::FontSpec;

use crate::{ContainerBox, FontUnits};

pub(crate) struct Ambient {
    device: Option<rush_css::Device>,
    print: bool,
    viewport: (f32, f32),
    focus: (Option<NodeId>, bool),
    containers: Vec<ContainerBox>,
    hover: (Vec<NodeId>, bool),
    state: crate::state::Snapshot,
    units: Vec<(FontSpec, FontUnits)>,
    checks: Option<crate::validity::Checks>,
    drafts: crate::fields::DraftList,
    animated: std::sync::Arc<crate::registered::Animated>,
}

impl Ambient {
    /// O estado desta thread.
    pub fn here() -> Ambient {
        Ambient {
            device: rush_css::device(),
            print: rush_css::print_media(),
            viewport: crate::VIEWPORT.with(|v| v.get()),
            focus: crate::focus_state(),
            containers: crate::containers(),
            hover: crate::anim::hover_state(),
            state: crate::state::snapshot(),
            units: crate::units::export_units(),
            checks: crate::validity::checks(),
            drafts: crate::fields::export_drafts(),
            animated: crate::registered::animated(),
        }
    }

    /// Faz valer nesta thread, que só existe para a cascata.
    pub fn enter(&self) {
        rush_css::set_device(self.device);
        if self.print {
            // Vale até a thread acabar.
            std::mem::forget(rush_css::print_media_scope());
        }
        crate::VIEWPORT.with(|v| v.set(self.viewport));
        crate::set_focus(self.focus.0, self.focus.1);
        crate::set_containers(self.containers.clone());
        crate::anim::set_hover_state(&self.hover);
        crate::state::restore(&self.state);
        crate::units::import_units(&self.units);
        crate::validity::restore_checks(self.checks);
        crate::fields::import_drafts(&self.drafts);
        crate::registered::set_animated(self.animated.clone());
    }
}
