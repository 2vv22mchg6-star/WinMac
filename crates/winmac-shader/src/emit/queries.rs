//! A program's walks of a ray-tracing structure as host ray queries
//! (`Options::ray_queries`; issue #241, phase 3): the translation itself
//! traces, with no replacement source and no table of programs.
//!
//! [`crate::ir::sites`] finds the walks and takes out each one it explains
//! in full, leaving one instruction that stands for a query
//! ([`crate::ir::sites::substitute`]). Here the program without those walks
//! is structured and tracked again and lowered with a [`Plan`]: which
//! instructions are queries and which host structure each traces
//! (`lower::bvh`), and which loads of a structure's root pointer are the
//! constant 1.
//!
//! The host binds the structure as it does for a replacement that declares
//! one (`winmac_gpu::shader_replace`, "Ray tracing"): root SRV
//! `t<SLOT_STRUCTURE + k> space1`, and a user-data dword of kind
//! [`USER_STRUCTURE`]` + k`, not read, that names the descriptor table and
//! the dword in it where the title's structure view stands.
//!
//! A program with a walk that is not taken is left as it is: half a
//! program's walks as queries would trace one structure two ways.

use std::cell::RefCell;
use std::rc::Rc;

use super::{EmitInput, HostShader, Options, emit_form, walk::Form};
use crate::ir::sites::{Query, sites, substitute};
use crate::native::HwStage;
use crate::{RootType, io, resource, structure};

/// The first root SRV of a host structure, `t248 space1`; at most
/// [`STRUCTURES`] of them.
pub const SLOT_STRUCTURE: u8 = 248;
pub const STRUCTURES: u8 = 4;
/// The user-data kind `USER_STRUCTURE + k` (`RootType::Other`): names the
/// structure view whose host top level is bound at
/// `t<SLOT_STRUCTURE + k>`. The number is the host's for a replacement's
/// declared view (`winmac_gpu::shader_replace::USER_RTAS`), so it binds a
/// translation's the same way.
pub const USER_STRUCTURE: u32 = 0x4c41_0105;

/// A query and the structure it traces.
pub(crate) struct Planned {
    pub query: Query,
    /// The structure's root SRV is `t<SLOT_STRUCTURE + k>`.
    pub k: u8,
    /// The title's root parameter, a descriptor table, and the dword in it
    /// where the structure view stands.
    pub slot: u8,
    pub dword: u32,
}

pub(crate) struct Plan {
    pub queries: Vec<Planned>,
    /// Code offsets of the loads of a structure's root pointer.
    pub roots: Vec<usize>,
}

thread_local! {
    static PLAN: RefCell<Option<Rc<Plan>>> = const { RefCell::new(None) };
}

/// The plan of the form being lowered, if it has queries.
pub(crate) fn current() -> Option<Rc<Plan>> {
    PLAN.with(|p| p.borrow().clone())
}

/// `input`'s program with its walks as host ray queries, if every walk is
/// one [`substitute`] takes and each traces a structure view of a table.
pub(super) fn form(input: &EmitInput<'_>, options: Options) -> Option<HostShader> {
    let native = input.native;
    if !options.ray_queries || native.stage != HwStage::Cs {
        return None;
    }
    WHY.with(|w| *w.borrow_mut() = None);
    let mut p = input.p.clone();
    let mut queries = Vec::new();
    loop {
        let all = sites(&p);
        let Some(first) = all.first() else { break };
        // The sites are found again after each is taken: taking one
        // renumbers the blocks.
        let (next, query) = match substitute(&p, first) {
            Ok(taken) => taken,
            Err(why) => {
                note(format!("a walk at {:#x} is not taken: {why}", p.blocks[first.entry].offset));
                return None;
            }
        };
        p = next;
        queries.push(query);
    }
    if queries.is_empty() {
        return None;
    }
    let st = structure::structure(&p).map_err(|e| note(format!("not structured: {e}"))).ok()?;
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).map_err(|e| note(format!("not tracked: {e}"))).ok()?;
    let io = io::raise(&p, native).map_err(|e| note(format!("io: {e}"))).ok()?;
    let site_at = |offset: usize| {
        p.blocks.iter().enumerate().find_map(|(b, block)| {
            block.insts.iter().position(|i| i.machine.offset == offset).map(|i| (b, i))
        })
    };
    let mut views: Vec<(u8, u32)> = Vec::new();
    let mut planned = Vec::new();
    let mut roots = Vec::new();
    for query in queries {
        let found = query.view.and_then(site_at).and_then(|site| res.scalar.iter().find(|(s, _)| *s == site)).map(|s| s.1);
        let Some(address) = found else {
            note(format!("the query at {:#x} traces a view that is not read from a load", query.at));
            return None;
        };
        let Some(rp) = native.layout.get(address.param) else {
            note(format!("the query at {:#x} traces a view not in a root parameter ({})", query.at, address.param));
            return None;
        };
        if rp.root != RootType::Table || address.dynamic.is_some() || address.offset % 4 != 0 {
            note(format!("the query at {:#x} traces a view that is not a table's", query.at));
            return None;
        }
        let view = (rp.slot, address.offset / 4);
        let k = match views.iter().position(|v| *v == view) {
            Some(k) => k,
            None => {
                views.push(view);
                views.len() - 1
            }
        };
        if k >= usize::from(STRUCTURES) {
            return None;
        }
        roots.extend(query.root);
        planned.push(Planned { query, k: k as u8, slot: view.0, dword: view.1 });
    }
    let form = Form { p, st, io, res };
    let input = EmitInput { c: input.c, native, p: &form.p, st: &form.st, io: &form.io, res: &form.res };
    PLAN.with(|p| *p.borrow_mut() = Some(Rc::new(Plan { queries: planned, roots })));
    let made = emit_form(&input, options, None);
    PLAN.with(|p| *p.borrow_mut() = None);
    made.map_err(|e| note(format!("not lowered: {e}"))).ok()
}

thread_local! {
    static WHY: RefCell<Option<String>> = const { RefCell::new(None) };
}

fn note(why: String) {
    WHY.with(|w| *w.borrow_mut() = Some(why));
}

/// Why the last program on this thread was not translated with its walks
/// as queries (a diagnostic), taken.
pub fn last_why() -> Option<String> {
    WHY.with(|w| w.borrow_mut().take())
}
