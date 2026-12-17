//! A walk whose own code of a candidate stays: the host query feeds it.
//!
//! [`super::substitute`] takes a walk out whole, which a walk with code of
//! the program's own in it (a candidate's alpha test) or one that does not
//! commit the nearest triangle (it keeps the front faces' and the back
//! faces' apart) does not allow. Such a walk keeps what it does with a
//! triangle and loses the rest:
//!
//! * the **triangle code** is the part of the loop a node pointer's kind
//!   below 4 lets in (`v_cmpx_gt_u32 exec, 4, kind`, to the join that puts
//!   EXEC back): the walk's test of t against the ray, its cull and opacity
//!   tests, the program's code of a candidate and the commit, all in the
//!   walk's own registers;
//! * everything else in the loop (the stack, the box and instance nodes,
//!   the ray in the instance's space) is the host's.
//!
//! The loop that is left makes one pass a candidate. Before it one
//! instruction traces ([`Candidates::trace`]). Each pass begins with one
//! that steps the query ([`Query::at`]) and writes what the triangle code
//! reads of the walk ([`Fed`]) as a triangle node of the console's would
//! leave it: the node test's four dwords (t, 1 or -1 by the facing, the
//! barycentrics), a triangle's kind, node pointers that are not 0, a node
//! word that says not opaque. The triangle code runs as it is. Then one
//! instruction ([`Candidates::commit`]) commits the candidate on the host
//! where the walk shortened its extent to the candidate's t, and says
//! whether the lane goes round again.
//!
//! A host query commits an opaque triangle itself, with no candidate. When
//! the query has no more candidates and its committed hit is nearer than
//! the walk's extent, one last pass feeds that hit as an opaque triangle,
//! which the walk's code commits without its candidate code.
//!
//! What the loop leaves is then in the walk's own registers, as the
//! program's code after it reads them; a register only the walk's lost
//! parts wrote keeps its value on entry or a constant ([`Role`]).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::{
    Field, Flow, Level, Made, Query, Role, Site, TMin, Traced, Word, copies, instance_choice, is_mask, node_pointers,
    node_reads, traced,
};
use crate::gfx10::{Fields, Operand};
use crate::ir::{Block, EXEC, Exit, Inst, Program, Reg, Value, rebuilt};

/// What the stepping instruction writes in a register the triangle code
/// reads of the walk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Fed {
    /// A result dword of the node test: 0 t times the sign, 1 the sign (1.0
    /// a front face, -1.0 a back face), 2 and 3 the barycentrics times it.
    Dword(u8),
    /// The node pointer's kind: 0, a triangle; 7 where there is no
    /// candidate, which the triangle code is not entered for.
    Kind,
    /// A node pointer: 1 while the pass has a triangle, 0 when the walk is
    /// over.
    Pointer,
    /// A dword of the triangle node's words from +48: 0 the geometry's
    /// index above the low byte, with the opaque bit (0 for a candidate, 1
    /// for the last pass's committed hit); 1 and 2 the primitive's index;
    /// 3 the order of the vertices as stored.
    Node(u8),
    /// The walk's word of the instance: its contribution to the hit group
    /// index from bit 7; the facing, cull and opacity bits below 0, which
    /// the host has applied.
    Instance,
}

/// The mask a query is traced with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mask {
    Fixed(u8),
    /// A register's low byte, from before the walk.
    Register(Reg),
}

/// What [`feed`] leaves of a walk, for the lowering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidates {
    /// The code offsets of the tracing and the committing instructions.
    pub trace: usize,
    pub commit: usize,
    /// The ray's registers at the trace: extent, origin, direction.
    pub ray: [Reg; 7],
    pub t_min: Option<Reg>,
    pub mask: Mask,
    /// What the stepping instruction writes, in the order of its writes
    /// (after them [`SCRATCH`]).
    pub fed: Vec<(Reg, Fed)>,
    /// The constants the tracing instruction writes.
    pub fixed: Vec<(Reg, u32)>,
    /// The registers it writes a scalar register's value to (a count of
    /// passes, as on entry): register, scalar.
    pub copied: Vec<(Reg, Reg)>,
    /// The register the latch reads and the value that goes round again.
    pub state: (Reg, u32),
    /// The loads inside the loop of the candidate's fields, by code offset.
    pub fields: Vec<(usize, Field)>,
}

/// The register the stepping instruction leaves the pass's kind in for the
/// committing one: 0 no candidate, 1 a candidate, 2 the committed hit fed
/// as the last pass. No program has this many VGPRs.
pub const SCRATCH: Reg = Reg::V(255);

fn scalar(o: Option<&Operand>) -> Option<u8> {
    match o {
        Some(Operand::Scalar { code, .. }) => Some(*code),
        _ => None,
    }
}

/// `s_mov exec, s<y>`: y.
fn puts_exec_back(inst: &Inst) -> Option<u8> {
    let Fields::Sop { dst, src, .. } = &inst.fields else { return None };
    (matches!(inst.name(), "s_mov_b32" | "s_mov_b64") && scalar(dst.as_ref()) == Some(EXEC))
        .then(|| scalar(src.first()))
        .flatten()
        .filter(|c| *c < 104)
}

/// `s_mov s<y>, exec`: y.
fn keeps_exec(inst: &Inst) -> Option<u8> {
    let Fields::Sop { dst, src, .. } = &inst.fields else { return None };
    (matches!(inst.name(), "s_mov_b32" | "s_mov_b64") && scalar(src.first()) == Some(EXEC))
        .then(|| scalar(dst.as_ref()))
        .flatten()
        .filter(|c| *c < 104)
}

/// Whether the walk `site` is one for [`feed`] and not [`super::substitute`]:
/// it has code of the program's own, or chooses by the face it met.
pub fn fed(p: &Program, site: &Site) -> bool {
    site.blocks.iter().any(|&b| {
        p.blocks[b].insts.iter().any(|inst| match &inst.fields {
            Fields::Image { .. } => !super::is_test(inst.name()),
            Fields::Buffer { .. } => true,
            Fields::Valu(v) => {
                inst.name().starts_with("v_cmp") && v.src.iter().any(|o| matches!(super::constant(o), Some(0xFE | 0xFF)))
            }
            _ => false,
        })
    })
}

/// The level of the node pointer `v` holds, if it is one: back through the
/// joins and copies to the pointers the node test was given
/// (`pointers`), by the choices on a node's kind ([`instance_choice`]).
fn pointer_level(
    p: &Program,
    flow: &Flow,
    body: &BTreeSet<usize>,
    pointers: &HashMap<Value, Level>,
    v: Value,
) -> Option<Level> {
    let mut levels = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut work: Vec<(Value, Option<Level>)> = vec![(v, None)];
    while let Some((x, told)) = work.pop() {
        if !seen.insert((x, told)) {
            continue;
        }
        if seen.len() > 4096 {
            return None;
        }
        if let Some(&level) = pointers.get(&x) {
            levels.insert(if level == Level::Either { told.unwrap_or(level) } else { level });
            continue;
        }
        match flow.made.get(&x) {
            None => {}
            Some(&Made::Phi(b, _)) | Some(&Made::Inst(b, _)) if !body.contains(&b) => {}
            Some(&Made::Phi(b, k)) => work.extend(p.blocks[b].phis[k].args.iter().map(|&a| (a, told))),
            Some(&Made::Inst(b, i)) => {
                let inst = &p.blocks[b].insts[i];
                if !copies(inst.name()) {
                    #[cfg(test)]
                    if std::env::var("LEVEL_DEBUG").is_ok() && !levels.is_empty() {
                        eprintln!("level: {v:?} is {levels:?} but also made by {} at {:#x}", inst.name(), inst.machine.offset);
                    }
                    return None;
                }
                // Not the register's old value, which only the lanes the
                // copy did not run in keep.
                let choice = instance_choice(p, flow, inst);
                let ops = &flow.operands[&(b, i)];
                for (r, y) in &inst.reads {
                    let mask = matches!(r, Reg::S(_)) && inst.name() == "v_cndmask_b32" && is_mask(inst, *r);
                    if !ops.contains(y) || matches!(r, Reg::S(EXEC) | Reg::S(127) | Reg::Scc) || mask {
                        continue;
                    }
                    let level = match choice {
                        Some((node, _)) if node == *y => Some(Level::Top),
                        Some((_, other)) if other == *y => Some(Level::Bottom),
                        _ => told,
                    };
                    work.push((*y, level));
                }
                // A constant a copy hands on: 0, no such node.
                let zero = match &inst.fields {
                    Fields::Valu(valu) => valu.src.iter().all(|o| super::constant(o).is_none_or(|k| k == 0)),
                    Fields::Sop { src, .. } => src.iter().all(|o| super::constant(o).is_none_or(|k| k == 0)),
                    _ => true,
                };
                if !zero {
                    #[cfg(test)]
                    if std::env::var("LEVEL_DEBUG").is_ok() {
                        eprintln!("level: {v:?} is handed a constant by {} at {:#x} (levels so far {levels:?})", inst.name(), inst.machine.offset);
                    }
                    return None;
                }
            }
        }
    }
    #[cfg(test)]
    if std::env::var("LEVEL_DEBUG").is_ok() && levels.len() > 1 {
        eprintln!("level: {v:?} is of {levels:?}");
    }
    let mut levels = levels.into_iter();
    match (levels.next(), levels.next()) {
        (Some(level), None) => Some(level),
        _ => None,
    }
}

/// The shape of a walk [`feed`] takes: its way round and its triangle code.
struct Shape {
    back: usize,
    latch: usize,
    out: usize,
    /// The scalar register the latch puts EXEC back from.
    kept: u8,
    state: (Reg, u32),
    /// The gate's block, the index of its compare there, and the register
    /// of the kind it compares.
    gate: usize,
    at: usize,
    kind: Reg,
    join: usize,
    first: usize,
    region: BTreeSet<usize>,
}

fn shape(p: &Program, site: &Site) -> Result<Shape, &'static str> {
    let body: BTreeSet<usize> = site.blocks.iter().copied().collect();
    let head = site.entry;
    // The way round: the latch, then a block that makes EXEC the lanes
    // still walking, then the head.
    let mut round = p.blocks[head].preds.iter().copied().filter(|q| body.contains(q));
    let (Some(back), None) = (round.next(), round.next()) else {
        return Err("a walk with more than one way round");
    };
    let [latch] = p.blocks[back].preds[..] else {
        return Err("a walk whose way round is joined");
    };
    let Exit::Branch { taken, not_taken: out } = p.blocks[latch].exit else {
        return Err("a walk whose latch does not branch");
    };
    if taken != back || !body.contains(&latch) || body.contains(&out) || site.exits != [out] || back == head || latch == head {
        return Err("a walk with ways out this reading does not take");
    }
    if !p.blocks[back].insts.iter().all(|i| matches!(i.fields, Fields::Sop { .. })) {
        return Err("a walk whose way round is not EXEC's alone");
    }
    // The latch puts back the EXEC the pass began with, kept once.
    let Some(kept) = p.blocks[latch].insts.first().and_then(puts_exec_back) else {
        return Err("a walk whose latch does not put EXEC back");
    };
    // The lanes that go round: `v_cmpx_ne_u32 exec, go, state` leaves.
    let state = p.blocks[latch].insts.iter().find_map(|inst| {
        let Fields::Valu(v) = &inst.fields else { return None };
        if inst.name() != "v_cmpx_ne_u32" {
            return None;
        }
        match (v.src.first()?, v.src.get(1)?) {
            (k, Operand::Vector { reg, .. }) => Some((Reg::V(*reg), super::constant(k)?)),
            _ => None,
        }
    });
    let Some(state) = state else {
        return Err("a walk whose latch does not test a state");
    };
    // The triangle code's gate.
    let mut gates = Vec::new();
    for &b in &body {
        for (i, inst) in p.blocks[b].insts.iter().enumerate() {
            let Fields::Valu(v) = &inst.fields else { continue };
            if inst.name() == "v_cmpx_gt_u32"
                && v.src.first().and_then(super::constant) == Some(4)
                && let Some(Operand::Vector { reg, .. }) = v.src.get(1)
            {
                gates.push((b, i, Reg::V(*reg)));
            }
        }
    }
    let [(gate, at, kind)] = gates[..] else {
        return Err("a walk with no one gate of its triangle code");
    };
    let Exit::Branch { taken: join, not_taken: first } = p.blocks[gate].exit else {
        return Err("a walk whose triangle gate does not branch");
    };
    let gate_insts = &p.blocks[gate].insts;
    let ends = at + 2 == gate_insts.len() && matches!(gate_insts[at + 1].fields, Fields::Sopp { .. });
    let saved = at.checked_sub(1).and_then(|k| keeps_exec(&gate_insts[k]));
    if !ends || saved.is_none() || p.blocks[join].insts.first().and_then(puts_exec_back) != saved {
        return Err("a walk whose triangle gate is not kept and put back");
    }
    // The triangle code: what the gate lets in, up to the join.
    let mut region = BTreeSet::new();
    let mut work = vec![first];
    while let Some(b) = work.pop() {
        if b == join || !region.insert(b) {
            continue;
        }
        if !body.contains(&b) || b == head || b == latch || b == back || b == gate {
            return Err("a walk whose triangle code leaves by more than its join");
        }
        work.extend(p.blocks[b].exit.successors());
    }
    if region.iter().any(|&b| p.blocks[b].preds.iter().any(|q| !region.contains(q) && *q != gate)) {
        return Err("a walk whose triangle code is entered past its gate");
    }
    if site.tests.iter().any(|t| region.contains(&t.block)) {
        return Err("a walk whose node test is in its triangle code");
    }
    Ok(Shape { back, latch, out, kept, state, gate, at, kind, join, first, region })
}

/// `p` with the walk `site` made a loop of the host query's candidates (the
/// module notes), and that query. Why not, otherwise.
///
/// `all`: the program's walks. What only the lost code of another of them
/// reads is not read: that walk is taken too, or the program is left as
/// it is.
pub fn feed(p: &Program, site: &Site, all: &[Site]) -> Result<(Program, Query), &'static str> {
    let [test] = site.tests[..] else {
        return Err("a walk of two node tests with code of the program's own in it");
    };
    if !test.wide {
        return Err("a walk of one 32-bit node test with code of the program's own in it");
    }
    let Some(words) = site.ray.filter(|_| site.ray_known()) else {
        return Err("a walk whose ray is not read");
    };
    let body: BTreeSet<usize> = site.blocks.iter().copied().collect();
    let head = site.entry;
    let flow = Flow::of(p);
    let mut outside = p.blocks[head].preds.iter().enumerate().filter(|(_, q)| !body.contains(q));
    let (Some((pre_at, _)), None) = (outside.next(), outside.next()) else {
        return Err("a walk entered from more than one block");
    };
    let Shape { back, latch, out, kept, state, gate, at, kind, join, first, region } = shape(p, site)?;
    let keep = p.blocks[latch].insts[0].read(Reg::S(kept)).and_then(|v| match flow.made.get(&v) {
        Some(&Made::Inst(b, i)) if body.contains(&b) && keeps_exec(&p.blocks[b].insts[i]) == Some(kept) => Some((b, i)),
        _ => None,
    });
    let Some(keep) = keep else {
        return Err("a walk whose pass does not keep EXEC once for its latch");
    };
    // What is lost: the loop's blocks but the triangle code, less the
    // instructions kept of them.
    let gone: BTreeSet<usize> = body.difference(&region).copied().collect();
    let mut pieces: BTreeSet<(usize, usize)> = BTreeSet::new();
    pieces.insert(keep);
    pieces.extend([(gate, at - 1), (gate, at), (gate, at + 1), (join, 0)]);
    pieces.extend((0..p.blocks[latch].insts.len()).map(|i| (latch, i)));
    pieces.extend((0..p.blocks[back].insts.len()).map(|i| (back, i)));
    let lost = |b: usize, i: usize| gone.contains(&b) && !pieces.contains(&(b, i));
    // The lost instructions a value is made by, through the joins.
    let makers = |v: Value| -> Vec<(usize, usize)> {
        let mut found = Vec::new();
        let mut seen = BTreeSet::new();
        let mut work = vec![v];
        while let Some(x) = work.pop() {
            if !seen.insert(x) || seen.len() > 4096 {
                continue;
            }
            match flow.made.get(&x) {
                Some(&Made::Phi(b, k)) => work.extend(p.blocks[b].phis[k].args.iter().copied()),
                Some(&Made::Inst(b, i)) if lost(b, i) => found.push((b, i)),
                _ => {}
            }
        }
        found
    };
    let mut foreign: BTreeSet<usize> = BTreeSet::new();
    for other in all.iter().filter(|o| o.entry != site.entry) {
        let theirs = if fed(p, other) { shape(p, other).map(|s| s.region).unwrap_or_default() } else { BTreeSet::new() };
        foreign.extend(other.blocks.iter().copied().filter(|b| !theirs.contains(b) && !body.contains(b)));
    }
    // An instruction of the triangle code that only keeps the walk's lost
    // state going (the next node's pointer): what it writes nothing kept
    // inside the loop reads. It goes too.
    let mut idle: BTreeSet<(usize, usize)> = BTreeSet::new();
    let unread = |b: usize, i: usize, idle: &BTreeSet<(usize, usize)>| {
        let inst = &p.blocks[b].insts[i];
        if !matches!(inst.fields, Fields::Valu(_)) || inst.writes.is_empty() || inst.writes.iter().any(|w| !matches!(w.0, Reg::V(_))) {
            return false;
        }
        let mut seen = BTreeSet::new();
        let mut work: Vec<Value> = inst.writes.iter().map(|w| w.1).collect();
        while let Some(x) = work.pop() {
            if !seen.insert(x) {
                continue;
            }
            if seen.len() > 512 {
                return false;
            }
            for &(rb, ri) in flow.readers.get(&x).map_or(&[][..], |r| r) {
                let kept = region.contains(&rb) || pieces.contains(&(rb, ri));
                if (rb, ri) != (b, i) && kept && !idle.contains(&(rb, ri)) && flow.operands[&(rb, ri)].contains(&x) {
                    return false;
                }
            }
            for &(pb, k) in flow.joined.get(&x).map_or(&[][..], |j| j) {
                if body.contains(&pb) {
                    work.push(p.blocks[pb].phis[k].value);
                }
            }
        }
        true
    };
    let pointers = node_pointers(p, &flow, &site.tests).0;
    let test_inst = &p.blocks[test.block].insts[test.inst];
    let Fields::Image { data: Operand::Vector { reg: data, .. }, addr, .. } = &test_inst.fields else {
        return Err("a node test that is not an image instruction");
    };
    let mut regs = Vec::new();
    for a in addr {
        if let Operand::Vector { reg, dwords } = *a {
            regs.extend((0..dwords).map(|k| reg + k));
        }
    }
    let ray: [Reg; 7] = std::array::from_fn(|k| Reg::V(regs[2 + k]));
    // What the kept code inside the loop reads of the lost code.
    let mut fed: BTreeMap<Reg, Fed> = BTreeMap::new();
    let mut left: HashMap<Value, Level> = HashMap::new();
    let mut memo: HashMap<Value, Option<Level>> = HashMap::new();
    let mut level = |v: Value| *memo.entry(v).or_insert_with(|| pointer_level(p, &flow, &body, &pointers, v));
    let mut why = None;
    let inside: Vec<(usize, usize)> = region
        .iter()
        .flat_map(|&b| (0..p.blocks[b].insts.len()).map(move |i| (b, i)))
        .chain(pieces.iter().copied())
        .collect();
    for &(b, i) in &inside {
        let inst = &p.blocks[b].insts[i];
        if idle.contains(&(b, i)) {
            continue;
        }
        for &(reg, v) in &inst.reads {
            if matches!(reg, Reg::S(EXEC) | Reg::S(127) | Reg::Scc) || reg == state.0 && pieces.contains(&(b, i)) {
                continue;
            }
            // The old value of a register the instruction writes is not an
            // operand: nothing is computed from it.
            if !flow.operands[&(b, i)].contains(&v) {
                continue;
            }
            let from = makers(v);
            if from.is_empty() {
                continue;
            }
            let class = if reg == kind {
                Some(Fed::Kind)
            } else if let Reg::V(r) = reg
                && (*data..*data + 4).contains(&r)
                && from.iter().all(|&m| m == (test.block, test.inst))
            {
                Some(Fed::Dword(r - *data))
            } else if let Some(l) = level(v) {
                left.insert(v, l);
                Some(Fed::Pointer)
            } else if from.iter().all(|&(mb, mi)| p.blocks[mb].insts[mi].name() == "global_load_dwordx4") {
                // The node's words from +48: the register's place in them.
                let (mb, mi) = from[0];
                match (&p.blocks[mb].insts[mi].fields, reg) {
                    (Fields::Flat { dst: Some(Operand::Vector { reg: d, .. }), .. }, Reg::V(r)) if r >= *d && r < *d + 4 => {
                        Some(Fed::Node(r - *d))
                    }
                    _ => None,
                }
            } else if from.iter().all(|&(mb, mi)| p.blocks[mb].insts[mi].name() == "v_bfi_b32") {
                Some(Fed::Instance)
            } else {
                None
            };
            match class {
                Some(class) if fed.get(&reg).is_none_or(|c| *c == class) => {
                    fed.insert(reg, class);
                }
                _ if region.contains(&b) && unread(b, i, &idle) => {
                    idle.insert((b, i));
                }
                _ => {
                    #[cfg(test)]
                    if std::env::var("SITES_DEBUG").is_ok() {
                        let from: Vec<String> =
                            from.iter().map(|&(mb, mi)| format!("{:#x}", p.blocks[mb].insts[mi].machine.offset)).collect();
                        eprintln!(
                            "feed: {:?} read at {:#x} by {} is the walk's, made at {}",
                            reg,
                            inst.machine.offset,
                            inst.name(),
                            from.join(",")
                        );
                    }
                    why = Some("a walk whose triangle code reads something of the walk's that is not explained");
                }
            }
        }
    }
    // What the code after the loop reads of the lost code.
    let role_of: HashMap<Reg, Role> = site.results.iter().copied().collect();
    let mut fixed: BTreeMap<Reg, u32> = BTreeMap::new();
    let mut copied: BTreeMap<Reg, Reg> = BTreeMap::new();
    // The scalar register `v` is a copy of, where every lost instruction
    // that makes it is `v_mov_b32 v, s` of one scalar that the loop only
    // counts in (`s_add_i32 s, s, 1`).
    let counter = |v: Value| -> Option<Reg> {
        let mut from = BTreeSet::new();
        for (mb, mi) in makers(v) {
            let inst = &p.blocks[mb].insts[mi];
            let Fields::Valu(valu) = &inst.fields else { return None };
            match (inst.name(), valu.src.first()) {
                ("v_mov_b32", Some(Operand::Scalar { code, .. })) if *code < 104 => from.insert(Reg::S(*code)),
                _ => return None,
            };
        }
        let mut from = from.into_iter();
        let (Some(scalar), None) = (from.next(), from.next()) else { return None };
        let counts = body.iter().all(|&b| {
            p.blocks[b].insts.iter().filter(|i| i.write(scalar).is_some()).all(|i| {
                let Fields::Sop { src, .. } = &i.fields else { return false };
                i.name() == "s_add_i32" && src.iter().any(|o| super::constant(o) == Some(1))
            })
        });
        counts.then_some(scalar)
    };
    for (b, block) in p.blocks.iter().enumerate() {
        if body.contains(&b) || foreign.contains(&b) {
            continue;
        }
        let operands = &flow.operands;
        let reads = block
            .insts
            .iter()
            .enumerate()
            .flat_map(|(i, inst)| inst.reads.iter().filter(move |r| operands[&(b, i)].contains(&r.1)).copied());
        for (reg, v) in reads {
            if matches!(reg, Reg::S(EXEC) | Reg::S(127) | Reg::Scc) {
                continue;
            }
            // A pointer the walk's own code committed, or the walk's.
            if let Some(l) = level(v) {
                left.insert(v, l);
                if !makers(v).is_empty() {
                    fed.entry(reg).or_insert(Fed::Pointer);
                }
                continue;
            }
            if makers(v).is_empty() {
                continue;
            }
            if fed.contains_key(&reg) {
                continue;
            }
            match role_of.get(&reg) {
                Some(Role::Kept | Role::Count | Role::Exec) | None => {}
                Some(&Role::Fixed(k)) => {
                    fixed.insert(reg, k);
                }
                // The walk's own registers, which the triangle code keeps.
                Some(_) if region.iter().any(|&r| p.blocks[r].insts.iter().any(|i| i.write(reg).is_some())) => {}
                // The ray's registers: the walk puts the instance's ray
                // there and the program's back when it leaves the
                // instance, so after it they hold what they did on entry.
                Some(_) if regs[2..].iter().any(|&r| Reg::V(r) == reg) => {}
                // A copy each pass of a scalar the walk counts its passes
                // in: the count, which the code after tests against the
                // walk's cap. A query's walk makes no passes: the scalar's
                // value on entry.
                Some(_) if counter(v).is_some() => {
                    copied.insert(reg, counter(v).unwrap());
                }
                // Anything else is the lost code's scratch (its stack,
                // the node it was at, its state): nothing a program's
                // source can read of a query. Where the code after the walk
                // names such a register, it is on a way no lane takes.
                Some(_) => {
                    #[cfg(test)]
                    if std::env::var("SCRATCH_DEBUG").is_ok() {
                        let from: Vec<String> =
                            makers(v).iter().map(|&(mb, mi)| format!("{:#x}:{}", p.blocks[mb].insts[mi].machine.offset, p.blocks[mb].insts[mi].name())).collect();
                        eprintln!("scratch {:#x}: {:?} read in block {:#x}, made at {}", p.blocks[head].offset, reg, block.offset, from.join(","));
                    }
                }
            }
        }
    }
    // The pointers the triangle code and the code after the loop hold, and
    // the fields of the candidate and of the committed hit they load.
    for &(b, i) in &inside {
        for &(_, v) in &p.blocks[b].insts[i].reads {
            if let Some(l) = level(v) {
                left.insert(v, l);
            }
        }
    }
    // And the pointers the loop leaves that a join after it takes (a walk
    // some lanes skip: the code after reads the join).
    for (b, block) in p.blocks.iter().enumerate() {
        if body.contains(&b) || foreign.contains(&b) {
            continue;
        }
        for phi in &block.phis {
            for &a in &phi.args {
                if flow.block_of(a).is_some_and(|ab| body.contains(&ab))
                    && let Some(l) = level(a)
                {
                    left.insert(a, l);
                }
            }
        }
    }
    if let Some(why) = why {
        return Err(why);
    }
    let apart: BTreeSet<usize> = gone.union(&foreign).copied().collect();
    let Some(loads) = node_reads(p, &flow, &apart, &left, true) else {
        #[cfg(test)]
        if std::env::var("SITES_DEBUG").is_ok() {
            eprintln!("  ^ in the walk at {:#x}", p.blocks[head].offset);
        }
        return Err("a walk whose code does something with a node pointer that is not explained");
    };
    let block_of = |offset: usize| p.blocks.iter().position(|block| block.insts.iter().any(|i| i.machine.offset == offset));
    let (candidate, committed): (Vec<_>, Vec<_>) =
        loads.into_iter().partition(|(offset, _)| block_of(*offset).is_some_and(|b| region.contains(&b)));
    // What the query is traced with.
    let Traced { view, view_also, root, mask, cull, t_min, opaque } = traced(p, &flow, site, pre_at, true, Some(first))?;
    // The ray is in the node test's registers when the walk begins.
    let at_entry = |reg: Reg, want: Value, read: Value| {
        if read == want {
            return true;
        }
        let Some(phi) = p.blocks[head].phis.iter().find(|phi| phi.reg == reg) else { return false };
        let mut x = phi.args[pre_at];
        for _ in 0..16 {
            if x == want {
                return true;
            }
            let Some(&Made::Inst(b, i)) = flow.made.get(&x) else { break };
            let inst = &p.blocks[b].insts[i];
            if inst.name() != "v_mov_b32" {
                break;
            }
            let ops = &flow.operands[&(b, i)];
            let Some(&(_, from)) = inst.reads.iter().find(|(r, v)| matches!(r, Reg::V(_)) && ops.contains(v)) else { break };
            x = from;
        }
        false
    };
    for (k, &reg) in ray.iter().enumerate() {
        let read = test_inst.read(reg).ok_or("a node test's ray")?;
        let want = match words[k] {
            Word::Before(v) => v,
            Word::Carried { entry } => entry,
            Word::Inside => unreachable!(),
        };
        if !at_entry(reg, want, read) {
            return Err("a walk whose ray is not in the node test's registers when it begins");
        }
    }
    let t_min = match t_min {
        None => None,
        Some((reg, v)) => {
            // The register holds it at the head: nothing in the loop
            // writes it, or the head carries it.
            let written = body.iter().any(|&b| p.blocks[b].insts.iter().any(|i| i.write(reg).is_some()));
            if written && !at_entry(reg, v, Value(u32::MAX)) {
                return Err("a walk whose t min is not in a register when it begins");
            }
            Some(reg)
        }
    };
    // The carriers: the node test with no descriptor, at code offsets of
    // lost instructions.
    let mut free = gone
        .iter()
        .flat_map(|&b| p.blocks[b].insts.iter().enumerate().filter(move |(i, _)| lost(b, *i)).map(|(_, inst)| inst.machine.offset))
        .filter(|&o| o != test_inst.machine.offset);
    let (Some(trace_at), Some(commit_at)) = (free.next(), free.next()) else {
        return Err("a walk with no room for its query");
    };
    let lanes = 1 + u8::from(p.wave64);
    let exec = || (0..lanes).map(|k| (Reg::S(EXEC + k), Value(0)));
    let carrier = |offset: usize, reads: Vec<Reg>, writes: Vec<Reg>| {
        let mut inst = test_inst.clone();
        inst.machine.offset = offset;
        if let Fields::Image { rsrc, .. } = &mut inst.fields {
            *rsrc = Operand::Scalar { code: crate::gfx10::NULL, dwords: 4 };
        }
        inst.reads = exec().chain(reads.into_iter().map(|r| (r, Value(0)))).collect();
        inst.writes = writes.into_iter().map(|r| (r, Value(0))).collect();
        inst
    };
    let fed: Vec<(Reg, Fed)> = fed.into_iter().collect();
    let fixed: Vec<(Reg, u32)> = fixed.into_iter().collect();
    let mask = match mask {
        super::Masked::Fixed(m) => Mask::Fixed(m),
        super::Masked::Register(reg) => Mask::Register(reg),
    };
    let copied: Vec<(Reg, Reg)> = copied.into_iter().collect();
    let mut trace_reads: Vec<Reg> = ray.to_vec();
    trace_reads.extend(copied.iter().map(|c| c.1));
    trace_reads.extend(t_min);
    if let Mask::Register(reg) = mask {
        trace_reads.push(reg);
    }
    let trace = carrier(
        trace_at,
        trace_reads,
        fixed.iter().map(|f| f.0).chain(copied.iter().map(|c| c.0)).chain([SCRATCH]).collect(),
    );
    let step = carrier(
        test_inst.machine.offset,
        vec![ray[0], SCRATCH],
        fed.iter().map(|f| f.0).chain([SCRATCH]).collect(),
    );
    let commit = carrier(commit_at, vec![ray[0], SCRATCH], vec![state.0]);
    // The new blocks, the loop's in the place of its first.
    let at_loop = *body.iter().next().unwrap();
    let mut number = vec![usize::MAX; p.blocks.len()];
    let mut blocks: Vec<Block> = Vec::new();
    let (mut t_block, mut e_block) = (0, 0);
    for (b, block) in p.blocks.iter().enumerate() {
        if b == at_loop {
            let new = |offset: usize, insts: Vec<Inst>| Block { offset, preds: Vec::new(), phis: Vec::new(), insts, exit: Exit::End };
            t_block = blocks.len();
            blocks.push(new(trace_at, vec![trace.clone()]));
            number[back] = blocks.len();
            blocks.push(new(p.blocks[back].offset, p.blocks[back].insts.clone()));
            e_block = blocks.len();
            let gate_insts = &p.blocks[gate].insts;
            blocks.push(new(
                p.blocks[head].offset,
                vec![
                    p.blocks[keep.0].insts[keep.1].clone(),
                    step.clone(),
                    gate_insts[at - 1].clone(),
                    gate_insts[at].clone(),
                    gate_insts[at + 1].clone(),
                ],
            ));
            for &r in &region {
                number[r] = blocks.len();
                let insts = p.blocks[r].insts.iter().enumerate().filter(|(i, _)| !idle.contains(&(r, *i))).map(|(_, inst)| {
                    let mut inst = inst.clone();
                    // A load of a candidate's field reads which pass this
                    // is: the last one's is the committed hit's.
                    if candidate.iter().any(|f| f.0 == inst.machine.offset) {
                        inst.reads.push((SCRATCH, Value(0)));
                    }
                    inst
                });
                blocks.push(new(p.blocks[r].offset, insts.collect()));
            }
            number[join] = blocks.len();
            blocks.push(new(p.blocks[join].offset, vec![p.blocks[join].insts[0].clone(), commit.clone()]));
            number[latch] = blocks.len();
            blocks.push(new(p.blocks[latch].offset, p.blocks[latch].insts.clone()));
        }
        if body.contains(&b) {
            continue;
        }
        number[b] = blocks.len();
        blocks.push(Block { offset: block.offset, preds: Vec::new(), phis: Vec::new(), insts: block.insts.clone(), exit: Exit::End });
    }
    // The ways on. From outside the loop begins at the trace; inside, the
    // head is the stepping block.
    let to = |b: usize, from_loop: bool| -> Result<usize, &'static str> {
        if b == head {
            return Ok(if from_loop { e_block } else { t_block });
        }
        match number[b] {
            usize::MAX => Err("a walk whose kept code goes on into its lost code"),
            n => Ok(n),
        }
    };
    let on = |exit: Exit, from_loop: bool| -> Result<Exit, &'static str> {
        Ok(match exit {
            Exit::Jump(t) => Exit::Jump(to(t, from_loop)?),
            Exit::Branch { taken, not_taken } => Exit::Branch { taken: to(taken, from_loop)?, not_taken: to(not_taken, from_loop)? },
            e => e,
        })
    };
    for (b, block) in p.blocks.iter().enumerate() {
        if body.contains(&b) {
            continue;
        }
        blocks[number[b]].exit = on(block.exit, false)?;
    }
    blocks[t_block].exit = Exit::Jump(e_block);
    blocks[number[back]].exit = Exit::Jump(e_block);
    blocks[e_block].exit = Exit::Branch { taken: number[join], not_taken: number[first] };
    for &r in &region {
        blocks[number[r]].exit = on(p.blocks[r].exit, true)?;
    }
    blocks[number[join]].exit = Exit::Jump(number[latch]);
    blocks[number[latch]].exit = Exit::Branch { taken: number[back], not_taken: number[out] };
    let program = rebuilt(blocks, p.wave64, p.thread_counts);
    let query = Query {
        at: test_inst.machine.offset,
        ray: [Value(0); 7],
        mask: match mask {
            Mask::Fixed(m) => m,
            Mask::Register(_) => 0xFF,
        },
        cull,
        t_min: TMin::Zero,
        opaque,
        results: Vec::new(),
        fields: committed,
        view,
        view_also,
        root,
        replaced: Vec::new(),
        candidates: Some(Candidates { trace: trace_at, commit: commit_at, ray, t_min, mask, fed, fixed, copied, state, fields: candidate }),
    };
    Ok((program, query))
}
