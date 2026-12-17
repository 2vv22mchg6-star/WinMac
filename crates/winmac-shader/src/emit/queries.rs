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
use crate::ir::sites::{Query, fed, feed, sites, substitute};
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

/// `p` with every walk taken out ([`substitute`]) and the queries left in
/// their places; `None` (and why, [`last_why`]) where a walk is not one
/// `substitute` takes, or `p` has none.
///
/// The last walk in code order is taken first, then the sites are found
/// again. A walk leaves its scratch registers as they were at its end, and
/// the next walk's loop joins them at its head before it writes them: to
/// the reading of the first walk alone they are results something uses.
/// With the later walk gone, nothing does.
pub(crate) fn take_all(p: &crate::ir::Program) -> Option<(crate::ir::Program, Vec<Query>)> {
    let mut p = p.clone();
    let mut queries: Vec<Query> = Vec::new();
    // First the walks whose own code of a candidate stays (`feed`): each
    // numbers the program's values again, which a query taken whole names.
    loop {
        let all = sites(&p);
        let Some(site) = all.iter().rev().find(|site| fed(&p, site)) else { break };
        match feed(&p, site, &all) {
            Ok((next, query)) => {
                p = next;
                queries.push(query);
            }
            Err(e) => {
                note(format!("a walk at {:#x} is not taken (): {e}", p.blocks[site.entry].offset));
                return None;
            }
        }
    }
    loop {
        let all = sites(&p);
        if all.is_empty() {
            break;
        }
        let mut taken = None;
        let mut why = None;
        for site in all.iter().rev() {
            match substitute(&p, site) {
                Ok(t) => {
                    taken = Some(t);
                    break;
                }
                Err(e) => {
                    why.get_or_insert_with(|| {
                        let other: Vec<String> = site
                            .leaves
                            .iter()
                            .map(|(reg, from)| {
                                let from: Vec<String> = from.iter().map(|(at, role)| format!("{at:#x}{role:?}")).collect();
                                format!("{reg:?}<-[{}]", from.join(","))
                            })
                            .collect();
                        format!("a walk at {:#x} is not taken ({}): {e}", p.blocks[site.entry].offset, other.join(" "))
                    });
                }
            }
        }
        let Some((next, query)) = taken else {
            note(why.unwrap_or_default());
            return None;
        };
        p = next;
        // A query taken before this one (a later walk) may read this
        // walk's results.
        for earlier in &mut queries {
            earlier.renamed(&query);
        }
        queries.push(query);
    }
    (!queries.is_empty()).then_some((p, queries))
}

/// `input`'s program with its walks as host ray queries, if every walk is
/// one [`substitute`] takes and each traces a structure view of a table.
pub(super) fn form(input: &EmitInput<'_>, options: Options) -> Option<HostShader> {
    let native = input.native;
    if !options.ray_queries || native.stage != HwStage::Cs {
        return None;
    }
    WHY.with(|w| *w.borrow_mut() = None);
    let Some((p, queries)) = take_all(input.p) else {
        return None;
    };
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
        let at_load = |offset: usize| site_at(offset).and_then(|site| res.scalar.iter().find(|(s, _)| *s == site)).map(|s| s.1);
        let found = query.view.and_then(at_load);
        let Some(address) = found else {
            note(format!("the query at {:#x} traces a view that is not read from a load", query.at));
            return None;
        };
        if let Some(other) = query.view_also.iter().find(|&&o| at_load(o) != Some(address)) {
            note(format!(
                "the query at {:#x} traces a view read from loads of more than one place ({:#x?} and {:#x}: {:?})",
                query.at,
                query.view,
                other,
                at_load(*other).map(|a| (a.param, a.offset))
            ));
            return None;
        }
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
        #[cfg(test)]
        if std::env::var("SITES_DEBUG").is_ok() {
            eprintln!("planned: query at {:#x} traces view {k}: root parameter {} dword {}", query.at, view.0, view.1);
        }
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
