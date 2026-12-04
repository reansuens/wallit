//! The standard ext-workspace-v1 Wayland protocol. No compositor specific IPC.
//!
//! The compositor sends workspace groups (each shown on some outputs) and workspaces (each in
//! a group, with a name, optional coordinates and a state). Changes come in batches closed by
//! a done event, and only then is the new state used.
//!
//! The number of a workspace: a number at the start of its name ("3" or "3:web"), else its
//! place in its group (sorted by coordinates when the compositor sends them, else in the order
//! they were announced). With several active workspaces on one output (Mango showing several
//! tags) the lowest number wins.

use std::collections::HashMap;

use wayland_client::backend::ObjectId;
use wayland_client::{event_created_child, Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols::ext::workspace::v1::client::{
    ext_workspace_group_handle_v1::{self, ExtWorkspaceGroupHandleV1},
    ext_workspace_handle_v1::{self, ExtWorkspaceHandleV1},
    ext_workspace_manager_v1::{self, ExtWorkspaceManagerV1},
};

use crate::State;

pub const ACTIVE: u32 = 1;
pub const URGENT: u32 = 2;
pub const HIDDEN: u32 = 4;

#[derive(Default)]
pub struct ExtState {
    pub mgr: Option<ExtWorkspaceManagerV1>,
    pub groups: HashMap<ObjectId, Group>,
    pub ws: HashMap<ObjectId, Ws>,
    seq: u64,
    pub dones: u32,
}

pub struct Group {
    pub handle: ExtWorkspaceGroupHandleV1,
    pub outputs: Vec<ObjectId>,
    pub ws: Vec<ObjectId>,
    seq: u64,
}

pub struct Ws {
    pub handle: ExtWorkspaceHandleV1,
    pub id: String,
    pub name: String,
    pub coords: Vec<u32>,
    pub state: u32,
    seq: u64,
}

/// a number at the start of a name: "3", "3:web", " 12 mail"
pub fn leading_number(name: &str) -> Option<u32> {
    let d: String = name.trim().chars().take_while(|c| c.is_ascii_digit()).collect();
    d.parse().ok()
}

/// number of a workspace that sits at place `pos` (0 based) of its group
pub fn ws_number(name: &str, pos: usize) -> u32 {
    leading_number(name).unwrap_or(pos as u32 + 1)
}

impl ExtState {
    pub fn stop(&mut self) {
        for (_, w) in self.ws.drain() {
            w.handle.destroy();
        }
        for (_, g) in self.groups.drain() {
            g.handle.destroy();
        }
        if let Some(m) = self.mgr.take() {
            m.stop();
        }
    }

    // workspaces of a group in their order
    fn ordered(&self, g: &Group) -> Vec<&Ws> {
        let mut v: Vec<&Ws> = g.ws.iter().filter_map(|id| self.ws.get(id)).collect();
        v.sort_by(|a, b| (a.coords.is_empty(), &a.coords, a.seq).cmp(&(b.coords.is_empty(), &b.coords, b.seq)));
        v
    }

    /// (output id, number of its active workspace)
    pub fn active(&self) -> Vec<(ObjectId, u32)> {
        let mut best: HashMap<ObjectId, u32> = HashMap::new();
        for g in self.groups.values() {
            for (pos, w) in self.ordered(g).into_iter().enumerate() {
                if w.state & ACTIVE == 0 {
                    continue;
                }
                let n = ws_number(&w.name, pos);
                for o in &g.outputs {
                    let e = best.entry(o.clone()).or_insert(n);
                    *e = (*e).min(n);
                }
            }
        }
        best.into_iter().collect()
    }

    /// readable dump for --list-workspaces
    pub fn dump(&self, out_name: &dyn Fn(&ObjectId) -> String) -> String {
        let mut s = String::new();
        let mut groups: Vec<&Group> = self.groups.values().collect();
        groups.sort_by_key(|g| g.seq);
        for (gi, g) in groups.iter().enumerate() {
            let outs: Vec<String> = g.outputs.iter().map(|o| out_name(o)).collect();
            s.push_str(&format!("group {} on outputs [{}]\n", gi + 1, outs.join(", ")));
            for (pos, w) in self.ordered(g).into_iter().enumerate() {
                let mut st = Vec::new();
                if w.state & ACTIVE != 0 {
                    st.push("active");
                }
                if w.state & URGENT != 0 {
                    st.push("urgent");
                }
                if w.state & HIDDEN != 0 {
                    st.push("hidden");
                }
                s.push_str(&format!(
                    "  name {:?} id {:?} coordinates {:?} state [{}] -> number {}\n",
                    w.name,
                    w.id,
                    w.coords,
                    st.join(" "),
                    ws_number(&w.name, pos)
                ));
            }
        }
        let loose = self.ws.values().filter(|w| !self.groups.values().any(|g| g.ws.contains(&w.handle.id()))).count();
        if loose > 0 {
            s.push_str(&format!("{} workspaces in no group\n", loose));
        }
        s
    }
}

impl Dispatch<ExtWorkspaceManagerV1, ()> for State {
    fn event(st: &mut Self, _: &ExtWorkspaceManagerV1, ev: ext_workspace_manager_v1::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        use ext_workspace_manager_v1::Event;
        match ev {
            Event::WorkspaceGroup { workspace_group } => {
                st.ext.seq += 1;
                let seq = st.ext.seq;
                st.ext.groups.insert(workspace_group.id(), Group { handle: workspace_group, outputs: vec![], ws: vec![], seq });
            }
            Event::Workspace { workspace } => {
                st.ext.seq += 1;
                let seq = st.ext.seq;
                st.ext.ws.insert(
                    workspace.id(),
                    Ws { handle: workspace, id: String::new(), name: String::new(), coords: vec![], state: 0, seq },
                );
            }
            Event::Done => {
                st.ext.dones += 1;
                st.ext_done(qh);
            }
            Event::Finished => {
                st.ext.mgr = None;
            }
            _ => {}
        }
    }

    event_created_child!(State, ExtWorkspaceManagerV1, [
        ext_workspace_manager_v1::EVT_WORKSPACE_GROUP_OPCODE => (ExtWorkspaceGroupHandleV1, ()),
        ext_workspace_manager_v1::EVT_WORKSPACE_OPCODE => (ExtWorkspaceHandleV1, ()),
    ]);
}

impl Dispatch<ExtWorkspaceGroupHandleV1, ()> for State {
    fn event(st: &mut Self, h: &ExtWorkspaceGroupHandleV1, ev: ext_workspace_group_handle_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        use ext_workspace_group_handle_v1::Event;
        let id = h.id();
        if let Event::Removed = ev {
            if let Some(g) = st.ext.groups.remove(&id) {
                g.handle.destroy();
            }
            return;
        }
        let g = match st.ext.groups.get_mut(&id) {
            Some(g) => g,
            None => return,
        };
        match ev {
            Event::OutputEnter { output } => {
                if !g.outputs.contains(&output.id()) {
                    g.outputs.push(output.id());
                }
            }
            Event::OutputLeave { output } => g.outputs.retain(|o| *o != output.id()),
            Event::WorkspaceEnter { workspace } => {
                if !g.ws.contains(&workspace.id()) {
                    g.ws.push(workspace.id());
                }
            }
            Event::WorkspaceLeave { workspace } => g.ws.retain(|w| *w != workspace.id()),
            _ => {}
        }
    }
}

impl Dispatch<ExtWorkspaceHandleV1, ()> for State {
    fn event(st: &mut Self, h: &ExtWorkspaceHandleV1, ev: ext_workspace_handle_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        use ext_workspace_handle_v1::Event;
        let id = h.id();
        if let Event::Removed = ev {
            if let Some(w) = st.ext.ws.remove(&id) {
                w.handle.destroy();
            }
            for g in st.ext.groups.values_mut() {
                g.ws.retain(|w| *w != id);
            }
            return;
        }
        let w = match st.ext.ws.get_mut(&id) {
            Some(w) => w,
            None => return,
        };
        match ev {
            Event::Id { id } => w.id = id,
            Event::Name { name } => w.name = name,
            Event::Coordinates { coordinates } => {
                w.coords = coordinates.chunks_exact(4).map(|c| u32::from_ne_bytes([c[0], c[1], c[2], c[3]])).collect()
            }
            Event::State { state } => {
                w.state = match state {
                    WEnum::Value(s) => s.bits(),
                    WEnum::Unknown(u) => u,
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_from_names() {
        assert_eq!(ws_number("3", 0), 3);
        assert_eq!(ws_number("3:web", 0), 3);
        assert_eq!(ws_number("web", 4), 5);
        assert_eq!(ws_number("", 0), 1);
    }
}
