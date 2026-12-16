//! Where a program walks a ray-tracing structure: the first step of turning
//! such a walk into a host ray query in the translation itself, with no
//! per-program table and no replacement source (issue #241, phase 3).
//!
//! The console's compiler inlines the traversal of a ray query into the
//! program: a loop that tests one node of the structure per pass
//! (`image_bvh_intersect_ray`, `image_bvh64_intersect_ray`; `emit::lower::bvh`
//! emulates the instruction), with its own stack, instance transform and
//! commit. Nothing marks the loop. Here it is found from the program's shape
//! alone, and what a query needs of it is read from the SSA form:
//!
//! * A **site** is a natural loop with a node test in its own body: not only
//!   in loops inside it. A loop whose node tests all lie in inner loops is
//!   code around walks (a loop over rays, over a tile's pixels) and its inner
//!   loops are looked at in its place.
//! * Its **entry** is the loop's head (every loop has one: `ir::build` copies
//!   blocks until it has), its **exits** the blocks outside it that its
//!   blocks branch to.
//! * Its **ray** is what the first node test in code order, the top level's,
//!   is given: extent, origin, direction, inverse direction. A walk tests the
//!   top level with the ray as the program made it and the bottom level with
//!   the ray in the instance's space, which it computes inside the loop. So
//!   each word of the top level's ray is either made before the loop
//!   ([`Word::Before`]) or carried round it ([`Word::Carried`], with its
//!   value on entry): the extent of a closest-hit walk shrinks at each
//!   commit. A word made inside the loop with no value on entry
//!   ([`Word::Inside`]) is a ray this reading does not explain, and the site
//!   is then not one to substitute.
//! * Its **results** are the registers the loop writes that code after it
//!   reads: the committed hit as the walk keeps it (node pointers, t,
//!   barycentrics, a pass count), which a query's committed fields have to
//!   stand in for.
//!
//! This finds and describes; it changes nothing. What each result register
//! means, and the walk's flags, mask and t min, are read by the next step.

use std::collections::{BTreeSet, HashMap};

use super::{Program, Reg, Value};
use crate::gfx10::{Fields, Operand};

/// One word of the ray a site's first node test is given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Word {
    /// Made before the loop: the same in every pass.
    Before(Value),
    /// Carried round the loop, with its one value on entry: what the loop
    /// puts in the register besides is its own (a committed t, the ray in an
    /// instance's space).
    Carried { entry: Value },
    /// Made inside the loop with no value on entry, or with more than one.
    Inside,
}

/// A node test of a site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Test {
    pub block: usize,
    pub inst: usize,
    pub offset: usize,
    /// `image_bvh64_intersect_ray`: the node pointer is two dwords.
    pub wide: bool,
}

/// A walk of a ray-tracing structure (the module notes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Site {
    /// The loop's head.
    pub entry: usize,
    /// The loop's blocks, in order.
    pub blocks: Vec<usize>,
    /// The blocks outside the loop its blocks branch to, in order.
    pub exits: Vec<usize>,
    /// The node tests in the loop's own body and in loops inside it, in code
    /// order.
    pub tests: Vec<Test>,
    /// The first test's ray: extent, origin xyz, direction xyz, inverse
    /// direction xyz. `None` where the test's operands are not that.
    pub ray: Option<[Word; 10]>,
    /// The registers the loop writes that code after it uses, in order, each
    /// with what the walk leaves in it ([`Role`]).
    pub results: Vec<(Reg, Role)>,
}

/// What a walk leaves in a result register, read from where the values the
/// loop puts there come from. A node test's four result dwords are, for a
/// triangle node, t's numerator and denominator and the numerators of the
/// barycentrics I and J (`emit::lower::bvh`); so a value computed from
/// dwords 0 and 1 is a t, from 1 and 2 an I, from 1 and 3 a J, and from the
/// denominator alone the side the ray met.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Role {
    /// The ray's extent, which the walk shortens at a commit: the committed
    /// t, or the ray's t max on a miss.
    Extent,
    /// A copy of the node pointer a node test was given: the committed
    /// triangle's or instance's pointer (0 or the value on entry on a miss).
    Pointer,
    /// A t the loop computed from a triangle test.
    T,
    BaryI,
    BaryJ,
    /// Computed from a triangle test's denominator alone: the facing.
    Facing,
    /// The register on entry plus a constant each pass: a count of passes.
    Count,
    /// EXEC, which a walk leaves as it found it or narrows.
    Exec,
    /// Anything else: not yet read.
    Other,
}

impl Site {
    /// Whether every result is one this reading explains.
    pub fn results_known(&self) -> bool {
        self.results.iter().all(|(_, role)| *role != Role::Other)
    }

    /// Whether the ray is one a query can be given: its extent, origin and
    /// direction each made before the loop or carried round it from one
    /// value. A query takes no inverse direction.
    pub fn ray_known(&self) -> bool {
        self.ray.is_some_and(|r| r[..7].iter().all(|w| !matches!(w, Word::Inside)))
    }
}

fn is_test(name: &str) -> bool {
    matches!(name, "image_bvh_intersect_ray" | "image_bvh64_intersect_ray")
}

/// Each block's immediate dominator (block 0 its own); `usize::MAX` for a
/// block nothing reaches. Cooper, Harvey and Kennedy's iteration over a
/// reverse post-order.
fn dominators(p: &Program) -> Vec<usize> {
    let n = p.blocks.len();
    let mut order = Vec::with_capacity(n);
    let mut seen = vec![false; n];
    let mut stack = vec![(0usize, 0usize)];
    seen[0] = true;
    while let Some(&mut (b, ref mut next)) = stack.last_mut() {
        let succ = p.blocks[b].exit.successors();
        if let Some(&s) = succ.get(*next) {
            *next += 1;
            if !seen[s] {
                seen[s] = true;
                stack.push((s, 0));
            }
        } else {
            order.push(b);
            stack.pop();
        }
    }
    order.reverse();
    let mut number = vec![usize::MAX; n];
    for (i, &b) in order.iter().enumerate() {
        number[b] = i;
    }
    let mut idom = vec![usize::MAX; n];
    idom[0] = 0;
    let meet = |idom: &[usize], mut a: usize, mut b: usize| {
        while a != b {
            while number[a] > number[b] {
                a = idom[a];
            }
            while number[b] > number[a] {
                b = idom[b];
            }
        }
        a
    };
    let mut changed = true;
    while changed {
        changed = false;
        for &b in order.iter().skip(1) {
            let mut new = usize::MAX;
            for &q in &p.blocks[b].preds {
                if idom[q] == usize::MAX {
                    continue;
                }
                new = if new == usize::MAX { q } else { meet(&idom, q, new) };
            }
            if new != idom[b] {
                idom[b] = new;
                changed = true;
            }
        }
    }
    idom
}

fn dominates(idom: &[usize], a: usize, mut b: usize) -> bool {
    loop {
        if a == b {
            return true;
        }
        if b == 0 || idom[b] == usize::MAX {
            return false;
        }
        b = idom[b];
    }
}

/// The program's natural loops, by head: the blocks that reach a back edge
/// to the head without passing it.
fn loops(p: &Program, idom: &[usize]) -> Vec<(usize, BTreeSet<usize>)> {
    let mut by_head: HashMap<usize, BTreeSet<usize>> = HashMap::new();
    for (b, block) in p.blocks.iter().enumerate() {
        if idom[b] == usize::MAX {
            continue;
        }
        for head in block.exit.successors() {
            if !dominates(idom, head, b) {
                continue;
            }
            let body = by_head.entry(head).or_default();
            body.insert(head);
            let mut work = vec![b];
            while let Some(x) = work.pop() {
                if body.insert(x) {
                    work.extend(p.blocks[x].preds.iter().copied().filter(|&q| idom[q] != usize::MAX));
                }
            }
        }
    }
    let mut all: Vec<_> = by_head.into_iter().collect();
    all.sort_by_key(|(head, _)| *head);
    all
}

/// The walks of `p`, by their entry (the module notes).
pub fn sites(p: &Program) -> Vec<Site> {
    let mut tests = Vec::new();
    for (b, block) in p.blocks.iter().enumerate() {
        for (i, inst) in block.insts.iter().enumerate() {
            if is_test(inst.name()) {
                tests.push(Test {
                    block: b,
                    inst: i,
                    offset: inst.machine.offset,
                    wide: inst.name() == "image_bvh64_intersect_ray",
                });
            }
        }
    }
    if tests.is_empty() {
        return Vec::new();
    }
    let idom = dominators(p);
    let loops = loops(p, &idom);
    // A loop with a node test in its own body: not only in loops inside it.
    let own: Vec<bool> = loops
        .iter()
        .enumerate()
        .map(|(k, (_, body))| {
            tests.iter().any(|t| {
                body.contains(&t.block)
                    && !loops.iter().enumerate().any(|(j, (h, l))| j != k && body.contains(h) && l.len() < body.len() && l.contains(&t.block))
            })
        })
        .collect();
    let flow = Flow::of(p);
    let mut out = Vec::new();
    for (k, (head, body)) in loops.iter().enumerate() {
        // A loop inside a site is part of that site's walk.
        let inside = loops.iter().enumerate().any(|(j, (_, l))| j != k && own[j] && l.contains(head) && l.len() > body.len());
        if !own[k] || inside {
            continue;
        }
        let mut mine: Vec<Test> = tests.iter().copied().filter(|t| body.contains(&t.block)).collect();
        mine.sort_by_key(|t| t.offset);
        let mut exits = BTreeSet::new();
        for &b in body {
            exits.extend(p.blocks[b].exit.successors().into_iter().filter(|s| !body.contains(s)));
        }
        let ray = ray(p, &flow, *head, body, &mine[0]);
        let results = results(p, &flow, *head, body, &mine, ray.as_ref());
        out.push(Site {
            entry: *head,
            blocks: body.iter().copied().collect(),
            exits: exits.into_iter().collect(),
            tests: mine,
            ray,
            results,
        });
    }
    out
}

/// The ray of the node test `t` of the loop `body` with head `head`.
fn ray(p: &Program, flow: &Flow, head: usize, body: &BTreeSet<usize>, t: &Test) -> Option<[Word; 10]> {
    let inst = &p.blocks[t.block].insts[t.inst];
    let Fields::Image { addr, a16, .. } = &inst.fields else {
        return None;
    };
    if *a16 {
        return None;
    }
    let mut regs = Vec::new();
    for a in addr {
        if let Operand::Vector { reg, dwords } = *a {
            regs.extend((0..dwords).map(|k| reg + k));
        }
    }
    let first = 1 + usize::from(t.wide);
    let mut words = [Word::Inside; 10];
    for (k, w) in words.iter_mut().enumerate() {
        let v = inst.read(Reg::V(*regs.get(first + k)?))?;
        *w = word(p, flow, head, body, v);
    }
    Some(words)
}

fn word(p: &Program, flow: &Flow, head: usize, body: &BTreeSet<usize>, v: Value) -> Word {
    let outside = |x: Value| flow.block_of(x).is_none_or(|b| !body.contains(&b));
    if outside(v) {
        return Word::Before(v);
    }
    // Carried round the loop by the head itself: its value on entry.
    if let Made::Phi(b, k) = flow.made[&v]
        && b == head
    {
        let block = &p.blocks[head];
        let mut from = block.preds.iter().zip(&block.phis[k].args).filter(|(q, _)| !body.contains(q)).map(|(_, &a)| a);
        if let (Some(entry), None) = (from.next(), from.next()) {
            return Word::Carried { entry };
        }
    }
    // The same value under two names (a register copied before the loop) is
    // one value.
    let named = |mut x: Value| {
        for _ in 0..16 {
            let Some(&Made::Inst(b, i)) = flow.made.get(&x) else { break };
            let inst = &p.blocks[b].insts[i];
            if inst.name() != "v_mov_b32" || !flow.passes[&(b, i)].is_empty() && body.contains(&b) {
                break;
            }
            let ops = &flow.operands[&(b, i)];
            let Some(&(_, from)) = inst.reads.iter().find(|(r, v)| matches!(r, Reg::V(_)) && ops.contains(v)) else { break };
            x = from;
        }
        x
    };
    // A walk that tests both levels at one node test keeps the ray in the
    // registers the test reads and puts the instance's ray there for the
    // bottom level, then the program's back. Back through the copies and the
    // joins, the values from before the loop are the ray on entry; what the
    // loop computes on the way is the other space's ray (the extent: a
    // committed t).
    let mut entry = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut work = vec![v];
    while let Some(x) = work.pop() {
        if !seen.insert(x) {
            continue;
        }
        if outside(x) {
            entry.insert(named(x));
            continue;
        }
        match flow.made[&x] {
            Made::Phi(b, k) => {
                let block = &p.blocks[b];
                for (q, &arg) in block.preds.iter().zip(&block.phis[k].args) {
                    // The head's values from outside are the entry's.
                    if b == head && !body.contains(q) {
                        entry.insert(named(arg));
                    } else {
                        work.push(arg);
                    }
                }
            }
            Made::Inst(b, i) => {
                let inst = &p.blocks[b].insts[i];
                work.extend(flow.passes[&(b, i)].iter().filter(|(_, into)| *into == x).map(|p| p.0));
                if copies(inst.name()) {
                    let ops = &flow.operands[&(b, i)];
                    work.extend(inst.reads.iter().filter(|(r, v)| matches!(r, Reg::V(_)) && ops.contains(v)).map(|r| r.1));
                }
            }
        }
    }
    let mut entry = entry.into_iter();
    match (entry.next(), entry.next()) {
        (Some(entry), None) => Word::Carried { entry },
        _ => Word::Inside,
    }
}

/// Where a value comes from.
#[derive(Clone, Copy)]
enum Made {
    Phi(usize, usize),
    Inst(usize, usize),
}

/// How the program's values flow: where each is made, what each instruction
/// names as operands (not the old value of a VGPR it writes, which the lanes
/// outside EXEC keep: that only passes through), and which values something
/// uses in the end.
struct Flow {
    made: HashMap<Value, Made>,
    /// By instruction: the values it reads as operands.
    operands: HashMap<(usize, usize), Vec<Value>>,
    /// By instruction: the old values that pass through it, each with the
    /// value it passes into.
    passes: HashMap<(usize, usize), Vec<(Value, Value)>>,
    live: BTreeSet<Value>,
}

impl Flow {
    fn of(p: &Program) -> Flow {
        let mut made = HashMap::new();
        let mut operands = HashMap::new();
        let mut passes = HashMap::new();
        let mut live = BTreeSet::new();
        for (b, block) in p.blocks.iter().enumerate() {
            for (k, phi) in block.phis.iter().enumerate() {
                made.insert(phi.value, Made::Phi(b, k));
            }
            for (i, inst) in block.insts.iter().enumerate() {
                for &(_, v) in &inst.writes {
                    made.insert(v, Made::Inst(b, i));
                }
                let named = super::walk::operand_vgprs(inst, p.wave64);
                let mut ops = Vec::new();
                let mut pass = Vec::new();
                for &(reg, v) in &inst.reads {
                    let old = match (reg, &named) {
                        (Reg::V(r), Some(named)) => !named.contains(&r),
                        _ => false,
                    };
                    match (old, inst.write(reg)) {
                        (true, Some(into)) => pass.push((v, into)),
                        _ => ops.push(v),
                    }
                }
                live.extend(ops.iter().copied());
                operands.insert((b, i), ops);
                passes.insert((b, i), pass);
            }
        }
        // A value that only passes into values nothing uses is not used.
        let mut feeds: HashMap<Value, Vec<Value>> = HashMap::new();
        for block in &p.blocks {
            for phi in &block.phis {
                for &a in &phi.args {
                    feeds.entry(phi.value).or_default().push(a);
                }
            }
        }
        for pass in passes.values() {
            for &(from, into) in pass {
                feeds.entry(into).or_default().push(from);
            }
        }
        let mut work: Vec<Value> = live.iter().copied().collect();
        while let Some(v) = work.pop() {
            for &from in feeds.get(&v).map_or(&[][..], |f| f) {
                if live.insert(from) {
                    work.push(from);
                }
            }
        }
        Flow { made, operands, passes, live }
    }

    fn block_of(&self, v: Value) -> Option<usize> {
        self.made.get(&v).map(|m| match *m {
            Made::Phi(b, _) | Made::Inst(b, _) => b,
        })
    }
}

/// Instructions that hand a value on unchanged (for some lanes).
fn copies(name: &str) -> bool {
    matches!(name, "v_mov_b32" | "s_mov_b32" | "v_cndmask_b32" | "v_readfirstlane_b32" | "s_cselect_b32")
}

/// The result registers of the loop `body` and what the walk leaves in each.
fn results(
    p: &Program,
    flow: &Flow,
    head: usize,
    body: &BTreeSet<usize>,
    tests: &[Test],
    ray: Option<&[Word; 10]>,
) -> Vec<(Reg, Role)> {
    // The loop's values something outside it uses: read as an operand there,
    // or passed into a value that is used.
    let mut out: BTreeSet<Value> = BTreeSet::new();
    let inside = |v: Value| flow.block_of(v).is_some_and(|b| body.contains(&b));
    for (b, block) in p.blocks.iter().enumerate() {
        if body.contains(&b) {
            continue;
        }
        for phi in &block.phis {
            if flow.live.contains(&phi.value) {
                out.extend(phi.args.iter().copied().filter(|&v| inside(v)));
            }
        }
        for i in 0..block.insts.len() {
            out.extend(flow.operands[&(b, i)].iter().copied().filter(|&v| inside(v)));
            out.extend(flow.passes[&(b, i)].iter().filter(|(v, into)| inside(*v) && flow.live.contains(into)).map(|p| p.0));
        }
    }
    let reg_of = |v: Value| match flow.made[&v] {
        Made::Phi(b, k) => p.blocks[b].phis[k].reg,
        Made::Inst(b, i) => p.blocks[b].insts[i].writes.iter().find(|w| w.1 == v).map(|w| w.0).unwrap(),
    };
    // The extent's register: the head's phi the first test's extent reads.
    let extent = tests.first().and_then(|t| {
        let inst = &p.blocks[t.block].insts[t.inst];
        let Fields::Image { addr, .. } = &inst.fields else { return None };
        let mut regs = Vec::new();
        for a in addr {
            if let Operand::Vector { reg, dwords } = *a {
                regs.extend((0..dwords).map(|k| reg + k));
            }
        }
        let reg = Reg::V(*regs.get(1 + usize::from(t.wide))?);
        matches!(ray?.first()?, Word::Carried { .. }).then_some(reg)
    });
    // The node pointers the tests are given, and the tests' result dwords.
    let mut pointers = BTreeSet::new();
    let mut dwords: HashMap<Value, u8> = HashMap::new();
    for t in tests {
        let inst = &p.blocks[t.block].insts[t.inst];
        let Fields::Image { data, addr, .. } = &inst.fields else { continue };
        if let Some(Operand::Vector { reg, .. }) = addr.first()
            && let Some(v) = inst.read(Reg::V(*reg))
        {
            pointers.insert(v);
        }
        if let Operand::Vector { reg, .. } = *data {
            for k in 0..4 {
                if let Some(v) = inst.write(Reg::V(reg + k)) {
                    dwords.insert(v, k);
                }
            }
        }
    }
    let mut by_reg: std::collections::BTreeMap<Reg, BTreeSet<Role>> = Default::default();
    for &v in &out {
        let reg = reg_of(v);
        let roles = by_reg.entry(reg).or_default();
        if matches!(reg, Reg::S(super::EXEC) | Reg::S(127)) {
            roles.insert(Role::Exec);
            continue;
        }
        if Some(reg) == extent {
            roles.insert(Role::Extent);
            continue;
        }
        // Back through the copies to what the loop put there.
        // A value reached only as the old value of a register an
        // instruction writes is what the lanes outside EXEC keep there: the
        // walk writes its results in the lanes that commit, so such a value
        // says what the register holds only where nothing else does.
        let mut weak = BTreeSet::new();
        let mut seen = BTreeSet::new();
        let mut work = vec![(v, false)];
        while let Some((x, kept)) = work.pop() {
            if !seen.insert((x, kept)) {
                continue;
            }
            if pointers.contains(&x) {
                if kept { weak.insert(Role::Pointer) } else { roles.insert(Role::Pointer) };
                continue;
            }
            match flow.made.get(&x) {
                // From before the loop: the value on entry, a miss's.
                None => {}
                Some(&Made::Phi(b, _)) | Some(&Made::Inst(b, _)) if !body.contains(&b) => {}
                Some(&Made::Phi(b, k)) => work.extend(p.blocks[b].phis[k].args.iter().map(|&a| (a, kept))),
                Some(&Made::Inst(b, i)) => {
                    let inst = &p.blocks[b].insts[i];
                    work.extend(flow.passes[&(b, i)].iter().filter(|(_, into)| *into == x).map(|p| (p.0, true)));
                    if copies(inst.name()) {
                        // Not the lane mask a choice is made by.
                        let mask = inst.name() == "v_cndmask_b32" || inst.name() == "s_cselect_b32";
                        let ops = &flow.operands[&(b, i)];
                        let values = inst.reads.iter().filter(|(r, v)| {
                            ops.contains(v)
                                && !matches!(r, Reg::S(super::EXEC) | Reg::S(127) | Reg::Scc)
                                && !(mask && matches!(r, Reg::S(_)) && inst.name() == "v_cndmask_b32" && is_mask(inst, *r))
                        });
                        work.extend(values.map(|r| (r.1, kept)));
                    } else {
                        let role = computed(p, flow, head, body, &dwords, reg, (b, i));
                        if kept { weak.insert(role) } else { roles.insert(role) };
                    }
                }
            }
        }
        if roles.is_empty() {
            roles.extend(weak);
        }
        if roles.is_empty() {
            // Only ever the value on entry: nothing of the walk.
            roles.insert(Role::Other);
        }
    }
    by_reg
        .into_iter()
        .map(|(reg, roles)| {
            let mut roles: Vec<Role> = roles.into_iter().collect();
            (reg, if roles.len() == 1 { roles.remove(0) } else { Role::Other })
        })
        .collect()
}

/// Whether `reg` is the lane mask `v_cndmask_b32` chooses by: its last
/// operand.
fn is_mask(inst: &super::Inst, reg: Reg) -> bool {
    let Fields::Valu(valu) = &inst.fields else {
        return false;
    };
    let Some(Operand::Scalar { code, .. }) = valu.src.last() else {
        return false;
    };
    matches!(reg, Reg::S(c) if c == *code || c == *code + 1)
}

/// What an instruction of the loop computes for a result register, from the
/// node tests' result dwords it is made of within one pass.
fn computed(
    p: &Program,
    flow: &Flow,
    head: usize,
    body: &BTreeSet<usize>,
    dwords: &HashMap<Value, u8>,
    reg: Reg,
    at: (usize, usize),
) -> Role {
    let inst = &p.blocks[at.0].insts[at.1];
    // The register plus a constant: a count.
    if matches!(inst.name(), "v_add_nc_u32" | "s_add_i32" | "s_add_u32" | "v_add_u32")
        && inst.read(reg).is_some()
        && flow.operands[&at].iter().filter(|v| flow.made.contains_key(v)).count() <= 2
        && inst.reads.iter().filter(|(r, _)| matches!(r, Reg::V(_))).all(|(r, _)| *r == reg)
    {
        return Role::Count;
    }
    let mut from = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut work: Vec<Value> = flow.operands[&at].clone();
    while let Some(x) = work.pop() {
        if !seen.insert(x) || seen.len() > 4096 {
            continue;
        }
        if let Some(&k) = dwords.get(&x) {
            from.insert(k);
            continue;
        }
        match flow.made.get(&x) {
            Some(&Made::Inst(b, i)) if body.contains(&b) => {
                // Values only: not the masks and flags that guard them.
                let inst = &p.blocks[b].insts[i];
                work.extend(
                    inst.reads
                        .iter()
                        .filter(|(r, v)| matches!(r, Reg::V(_)) && flow.operands[&(b, i)].contains(v))
                        .map(|r| r.1),
                );
            }
            // Not across passes.
            Some(&Made::Phi(b, k)) if body.contains(&b) && b != head => {
                work.extend(p.blocks[b].phis[k].args.iter().copied());
            }
            _ => {}
        }
    }
    let from: Vec<u8> = from.into_iter().collect();
    match from[..] {
        [0, 1] => Role::T,
        [1, 2] => Role::BaryI,
        [1, 3] => Role::BaryJ,
        [1] => Role::Facing,
        _ => Role::Other,
    }
}
