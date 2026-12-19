//! Job-graph scheduling: DAG parsing (TOML), cycle detection, critical path,
//! list-scheduling prediction and a work-stealing executor on std threads.

use crate::common::{EngError, Result, Rng};
use serde::Deserialize;
use std::collections::{HashMap, VecDeque};
use std::hint::black_box;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Condvar, Mutex};

#[derive(Debug, Deserialize)]
pub struct TaskSpec {
    pub name: String,
    /// Abstract work units (1 unit = `UNIT_ITERS` dependent ALU steps).
    #[serde(default)]
    pub cost: u32,
    #[serde(default)]
    pub deps: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct GraphFile {
    #[serde(default)]
    task: Vec<TaskSpec>,
}

pub const UNIT_ITERS: u32 = 64;

/// Compressed DAG: predecessor and successor lists in CSR form.
#[derive(Debug, Clone)]
pub struct Graph {
    pub names: Vec<String>,
    pub cost: Vec<u32>,
    pub pred_off: Vec<u32>,
    pub preds: Vec<u32>,
    pub succ_off: Vec<u32>,
    pub succs: Vec<u32>,
}

impl Graph {
    pub fn len(&self) -> usize {
        self.names.len()
    }
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
    pub fn preds_of(&self, i: usize) -> &[u32] {
        &self.preds[self.pred_off[i] as usize..self.pred_off[i + 1] as usize]
    }
    pub fn succs_of(&self, i: usize) -> &[u32] {
        &self.succs[self.succ_off[i] as usize..self.succ_off[i + 1] as usize]
    }

    pub fn from_edges(names: Vec<String>, cost: Vec<u32>, deps: &[Vec<u32>]) -> Graph {
        let n = names.len();
        let mut pred_off = vec![0u32; n + 1];
        let mut succ_cnt = vec![0u32; n + 1];
        for (i, d) in deps.iter().enumerate() {
            pred_off[i + 1] = pred_off[i] + d.len() as u32;
            for &p in d {
                succ_cnt[p as usize + 1] += 1;
            }
        }
        for i in 0..n {
            succ_cnt[i + 1] += succ_cnt[i];
        }
        let preds: Vec<u32> = deps.iter().flatten().copied().collect();
        let mut fill = succ_cnt.clone();
        let mut succs = vec![0u32; preds.len()];
        for (i, d) in deps.iter().enumerate() {
            for &p in d {
                succs[fill[p as usize] as usize] = i as u32;
                fill[p as usize] += 1;
            }
        }
        Graph {
            names,
            cost,
            pred_off,
            preds,
            succ_off: succ_cnt,
            succs,
        }
    }

    pub fn parse_toml(text: &str) -> Result<Graph> {
        let f: GraphFile = toml::from_str(text).map_err(|e| EngError::Parse(e.to_string()))?;
        let mut idx = HashMap::new();
        for (i, t) in f.task.iter().enumerate() {
            if idx.insert(t.name.as_str(), i as u32).is_some() {
                return Err(EngError::Invalid(format!("duplicate task '{}'", t.name)));
            }
        }
        let mut deps = Vec::with_capacity(f.task.len());
        for t in &f.task {
            let mut d = Vec::with_capacity(t.deps.len());
            for name in &t.deps {
                d.push(*idx.get(name.as_str()).ok_or_else(|| {
                    EngError::Invalid(format!("task '{}' depends on unknown '{name}'", t.name))
                })?);
            }
            deps.push(d);
        }
        let names = f.task.iter().map(|t| t.name.clone()).collect();
        let cost = f.task.iter().map(|t| t.cost).collect();
        Ok(Graph::from_edges(names, cost, &deps))
    }

    /// Layered random DAG: each task depends on up to 3 tasks in a trailing window.
    pub fn random(n: usize, max_cost: u32, seed: u64) -> Graph {
        let mut r = Rng::new(seed);
        let mut deps = Vec::with_capacity(n);
        for i in 0..n {
            let mut d: Vec<u32> = Vec::new();
            if i > 0 {
                let k = r.below(4);
                for _ in 0..k {
                    let lo = i.saturating_sub(64);
                    let p = lo as u32 + r.below((i - lo) as u32);
                    if !d.contains(&p) {
                        d.push(p);
                    }
                }
            }
            deps.push(d);
        }
        let cost = (0..n).map(|_| 1 + r.below(max_cost.max(1))).collect();
        Graph::from_edges((0..n).map(|i| format!("t{i}")).collect(), cost, &deps)
    }

    /// Kahn topological order, or the names of one cycle if the graph is cyclic.
    pub fn topo_order(&self) -> std::result::Result<Vec<u32>, Vec<String>> {
        let n = self.len();
        let mut indeg: Vec<u32> = (0..n).map(|i| self.preds_of(i).len() as u32).collect();
        let mut q: VecDeque<u32> = (0..n as u32).filter(|&i| indeg[i as usize] == 0).collect();
        let mut order = Vec::with_capacity(n);
        while let Some(i) = q.pop_front() {
            order.push(i);
            for &s in self.succs_of(i as usize) {
                indeg[s as usize] -= 1;
                if indeg[s as usize] == 0 {
                    q.push_back(s);
                }
            }
        }
        if order.len() == n {
            return Ok(order);
        }
        // Walk predecessors among unresolved nodes until a node repeats.
        let start = (0..n).find(|&i| indeg[i] > 0).expect("cyclic node");
        let mut seen = vec![usize::MAX; n];
        let mut path = Vec::new();
        let mut cur = start;
        while seen[cur] == usize::MAX {
            seen[cur] = path.len();
            path.push(cur);
            cur = *self
                .preds_of(cur)
                .iter()
                .find(|&&p| indeg[p as usize] > 0)
                .expect("unresolved node has unresolved pred") as usize;
        }
        let mut cyc: Vec<String> = path[seen[cur]..]
            .iter()
            .rev()
            .map(|&i| self.names[i].clone())
            .collect();
        cyc.push(cyc[0].clone());
        Err(cyc)
    }

    /// (critical-path cost, task names along it, bottom levels per task).
    pub fn critical_path(&self, order: &[u32]) -> (u64, Vec<String>, Vec<u64>) {
        let n = self.len();
        let mut bl = vec![0u64; n];
        let mut next = vec![u32::MAX; n];
        for &i in order.iter().rev() {
            let i = i as usize;
            let mut best = 0;
            for &s in self.succs_of(i) {
                if bl[s as usize] > best {
                    best = bl[s as usize];
                    next[i] = s;
                }
            }
            bl[i] = best + self.cost[i] as u64;
        }
        let (mut cur, &len) = bl
            .iter()
            .enumerate()
            .max_by_key(|&(i, &b)| (b, std::cmp::Reverse(i)))
            .unwrap_or((0, &0));
        let mut path = Vec::new();
        if n > 0 {
            loop {
                path.push(self.names[cur].clone());
                if next[cur] == u32::MAX {
                    break;
                }
                cur = next[cur] as usize;
            }
        }
        (len, path, bl)
    }

    /// Greedy list-scheduling makespan on `p` identical workers, highest bottom level first.
    pub fn list_schedule(&self, p: usize, bl: &[u64]) -> u64 {
        use std::cmp::Reverse;
        use std::collections::BinaryHeap;
        let n = self.len();
        let mut indeg: Vec<u32> = (0..n).map(|i| self.preds_of(i).len() as u32).collect();
        let mut ready: BinaryHeap<(u64, Reverse<u32>)> = (0..n as u32)
            .filter(|&i| indeg[i as usize] == 0)
            .map(|i| (bl[i as usize], Reverse(i)))
            .collect();
        let mut running: BinaryHeap<Reverse<(u64, u32)>> = BinaryHeap::new();
        let (mut now, mut free) = (0u64, p.max(1));
        loop {
            while free > 0 {
                let Some((_, Reverse(i))) = ready.pop() else {
                    break;
                };
                running.push(Reverse((now + self.cost[i as usize] as u64, i)));
                free -= 1;
            }
            let Some(Reverse((t, i))) = running.pop() else {
                break;
            };
            now = t;
            free += 1;
            for &s in self.succs_of(i as usize) {
                indeg[s as usize] -= 1;
                if indeg[s as usize] == 0 {
                    ready.push((bl[s as usize], Reverse(s)));
                }
            }
        }
        now
    }
}

/// Synthetic CPU work: `cost * UNIT_ITERS` dependent LCG steps.
#[inline]
pub fn do_work(cost: u32, salt: u64) -> u64 {
    // xorshift-multiply chain: non-affine, so the optimizer cannot fold it.
    let mut x = black_box(salt | 1);
    for _ in 0..cost * UNIT_ITERS {
        x ^= x >> 29;
        x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    }
    black_box(x)
}

/// Reusable executor state: every buffer is allocated once, reset per run.
pub struct Executor {
    pending: Vec<AtomicU32>,
    queues: Vec<Mutex<VecDeque<u32>>>,
    remaining: AtomicUsize,
    clock: AtomicU64,
    pub start: Vec<AtomicU64>,
    pub end: Vec<AtomicU64>,
    pub runs: Vec<AtomicU32>,
    pub steals: AtomicU64,
    // persistent-pool control
    epoch: AtomicU64,
    epoch_lock: Mutex<u64>,
    epoch_cv: Condvar,
    helpers_done: AtomicUsize,
    helper_acc: AtomicU64,
}

const STOP: u64 = u64::MAX;

impl Executor {
    pub fn new(g: &Graph, workers: usize) -> Self {
        let n = g.len();
        let atom32 = |v: u32| (0..n).map(|_| AtomicU32::new(v)).collect::<Vec<_>>();
        let atom64 = || (0..n).map(|_| AtomicU64::new(0)).collect::<Vec<_>>();
        Executor {
            pending: atom32(0),
            queues: (0..workers.max(1))
                .map(|_| Mutex::new(VecDeque::with_capacity(n)))
                .collect(),
            remaining: AtomicUsize::new(0),
            clock: AtomicU64::new(0),
            start: atom64(),
            end: atom64(),
            runs: atom32(0),
            steals: AtomicU64::new(0),
            epoch: AtomicU64::new(0),
            epoch_lock: Mutex::new(0),
            epoch_cv: Condvar::new(),
            helpers_done: AtomicUsize::new(0),
            helper_acc: AtomicU64::new(0),
        }
    }

    fn reset(&self, g: &Graph) {
        for i in 0..g.len() {
            self.pending[i].store(g.preds_of(i).len() as u32, Relaxed);
            self.runs[i].store(0, Relaxed);
        }
        self.remaining.store(g.len(), Relaxed);
        self.clock.store(0, Relaxed);
        self.steals.store(0, Relaxed);
        let w = self.queues.len();
        let mut k = 0;
        for i in 0..g.len() {
            if g.preds_of(i).is_empty() {
                self.queues[k % w]
                    .lock()
                    .expect("queue")
                    .push_back(i as u32);
                k += 1;
            }
        }
    }

    fn worker(&self, g: &Graph, me: usize) -> u64 {
        let w = self.queues.len();
        let mut acc = 0u64;
        let mut idle = 0u32;
        while self.remaining.load(Acquire) > 0 {
            let mut job = self.queues[me].lock().expect("queue").pop_back();
            if job.is_none() {
                for k in 1..w {
                    let v = (me + k) % w;
                    // try_lock: never block the victim's owner; skip busy queues
                    let stolen = match self.queues[v].try_lock() {
                        Ok(mut q) => q.pop_front(),
                        Err(_) => None,
                    };
                    if let Some(j) = stolen {
                        self.steals.fetch_add(1, Relaxed);
                        job = Some(j);
                        break;
                    }
                }
            }
            let Some(i) = job else {
                backoff(&mut idle);
                continue;
            };
            idle = 0;
            let i = i as usize;
            self.start[i].store(self.clock.fetch_add(1, AcqRel), Relaxed);
            self.runs[i].fetch_add(1, Relaxed);
            acc = acc.wrapping_add(do_work(g.cost[i], i as u64));
            self.end[i].store(self.clock.fetch_add(1, AcqRel), Relaxed);
            for &s in g.succs_of(i) {
                if self.pending[s as usize].fetch_sub(1, AcqRel) == 1 {
                    self.queues[me].lock().expect("queue").push_back(s);
                }
            }
            self.remaining.fetch_sub(1, AcqRel);
        }
        acc
    }

    /// Executes the whole graph once, spawning the helper threads for this
    /// run only (simple, but pays thread start-up every call).
    pub fn run(&self, g: &Graph) -> u64 {
        self.with_pool(g, |run| run())
    }

    /// Starts `workers - 1` persistent helper threads, then calls `f` with a
    /// `run` closure that executes the whole graph once per call (the calling
    /// thread is worker 0). Helpers sleep on a condvar between runs, so
    /// repeated runs pay only a wake-up, never a thread spawn.
    pub fn with_pool<R>(&self, g: &Graph, f: impl FnOnce(&dyn Fn() -> u64) -> R) -> R {
        let w = self.queues.len();
        if w == 1 {
            return f(&|| {
                self.reset(g);
                self.worker(g, 0)
            });
        }
        self.publish_epoch(0);
        std::thread::scope(|s| {
            for k in 1..w {
                s.spawn(move || self.helper_loop(g, k, 0));
            }
            let run = || self.run_epoch(g);
            let r = f(&run);
            self.publish_epoch(STOP);
            r
        })
    }

    fn publish_epoch(&self, e: u64) {
        let mut guard = self.epoch_lock.lock().expect("epoch lock");
        *guard = e;
        self.epoch.store(e, Release);
        drop(guard);
        self.epoch_cv.notify_all();
    }

    fn helper_loop(&self, g: &Graph, me: usize, mut seen: u64) {
        loop {
            let mut spins = 0u32;
            let mut e = self.epoch.load(Acquire);
            while e == seen && spins < 4096 {
                if spins < 1024 {
                    std::hint::spin_loop();
                } else {
                    std::thread::yield_now();
                }
                spins += 1;
                e = self.epoch.load(Acquire);
            }
            if e == seen {
                let mut guard = self.epoch_lock.lock().expect("epoch lock");
                while *guard == seen {
                    guard = self.epoch_cv.wait(guard).expect("epoch wait");
                }
                e = *guard;
            }
            if e == STOP {
                return;
            }
            seen = e;
            let acc = self.worker(g, me);
            self.helper_acc.fetch_add(acc, AcqRel);
            self.helpers_done.fetch_add(1, AcqRel);
        }
    }

    fn run_epoch(&self, g: &Graph) -> u64 {
        self.reset(g);
        self.helpers_done.store(0, Relaxed);
        self.helper_acc.store(0, Relaxed);
        let next = self.epoch.load(Relaxed) + 1;
        self.publish_epoch(next);
        let mut acc = self.worker(g, 0);
        let helpers = self.queues.len() - 1;
        let mut spins = 0u32;
        while self.helpers_done.load(Acquire) < helpers {
            backoff(&mut spins);
        }
        acc = acc.wrapping_add(self.helper_acc.load(Acquire));
        acc
    }

    /// Every task ran exactly once and started after all its predecessors finished.
    pub fn verify(&self, g: &Graph) -> std::result::Result<(), String> {
        for i in 0..g.len() {
            let r = self.runs[i].load(Relaxed);
            if r != 1 {
                return Err(format!("task '{}' ran {r} times", g.names[i]));
            }
            let st = self.start[i].load(Relaxed);
            for &p in g.preds_of(i) {
                if self.end[p as usize].load(Relaxed) >= st {
                    return Err(format!(
                        "task '{}' started before dep '{}' finished",
                        g.names[i], g.names[p as usize]
                    ));
                }
            }
        }
        Ok(())
    }
}

#[inline]
fn backoff(spins: &mut u32) {
    *spins = spins.saturating_add(1);
    if *spins > 128 {
        std::thread::yield_now();
    } else {
        std::hint::spin_loop();
    }
}

/// Serial reference execution in topological order.
pub fn run_serial(g: &Graph, order: &[u32]) -> u64 {
    order.iter().fold(0u64, |a, &i| {
        a.wrapping_add(do_work(g.cost[i as usize], i as u64))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIAMOND: &str = r#"
        [[task]]
        name = "a"
        cost = 2
        [[task]]
        name = "b"
        cost = 5
        deps = ["a"]
        [[task]]
        name = "c"
        cost = 1
        deps = ["a"]
        [[task]]
        name = "d"
        cost = 3
        deps = ["b", "c"]
    "#;

    #[test]
    fn critical_path_and_schedule() {
        let g = Graph::parse_toml(DIAMOND).unwrap();
        let order = g.topo_order().unwrap();
        let (len, path, bl) = g.critical_path(&order);
        assert_eq!(len, 10);
        assert_eq!(path, vec!["a", "b", "d"]);
        assert_eq!(g.list_schedule(1, &bl), 11);
        assert_eq!(g.list_schedule(2, &bl), 10);
    }

    #[test]
    fn detects_cycle() {
        let t = r#"
            [[task]]
            name = "x"
            deps = ["z"]
            [[task]]
            name = "y"
            deps = ["x"]
            [[task]]
            name = "z"
            deps = ["y"]
            [[task]]
            name = "free"
        "#;
        let g = Graph::parse_toml(t).unwrap();
        let cyc = g.topo_order().unwrap_err();
        assert_eq!(cyc.len(), 4);
        assert_eq!(cyc.first(), cyc.last());
        assert!(!cyc.contains(&"free".to_string()));
    }

    #[test]
    fn parallel_executor_respects_dependencies() {
        let g = Graph::random(500, 4, 3);
        let order = g.topo_order().unwrap();
        let ex = Executor::new(&g, 4);
        for _ in 0..3 {
            let par = ex.run(&g);
            ex.verify(&g).unwrap();
            assert_eq!(par, run_serial(&g, &order), "same work result");
        }
    }

    #[test]
    fn unknown_dep_is_error() {
        let t = "[[task]]\nname = \"a\"\ndeps = [\"nope\"]\n";
        assert!(Graph::parse_toml(t).is_err());
    }
}
