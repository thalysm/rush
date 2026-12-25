//! Threads que fazem trabalho que espera (rede), com vez para todos.
//!
//! Cada trabalho é de um grupo (uma aba, um servidor). Um grupo só começa
//! outro trabalho enquanto tem menos em curso do que as vagas que sobram:
//! sozinho, chega à metade delas; o seguinte ainda acha a metade do resto. Um
//! servidor que não responde prende os trabalhos dele, nunca todas as vagas.
//!
//! As threads nascem quando faltam e acabam depois de um tempo sem trabalho.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

/// Uma thread sem trabalho por este tempo acaba.
const IDLE: Duration = Duration::from_secs(10);

/// De quem é um trabalho.
pub trait Group: Eq + Hash + Clone + Send + 'static {}

impl<K: Eq + Hash + Clone + Send + 'static> Group for K {}

struct Waiting<K, T> {
    group: K,
    prio: u8,
    seq: u64,
    job: T,
}

struct State<K, T> {
    waiting: Vec<Waiting<K, T>>,
    /// Em curso por grupo (os zerados saem).
    running: HashMap<K, usize>,
    total: usize,
    idle: usize,
    seq: u64,
    closed: bool,
}

/// O que cada thread faz com um trabalho.
type Run<K, T> = Box<dyn Fn(&Turn<K, T>, T) + Send + Sync>;

pub struct Crew<K: Group, T> {
    st: Mutex<State<K, T>>,
    cv: Condvar,
    name: &'static str,
    /// Trabalhos em curso ao todo.
    max: usize,
    /// Quantos de um grupo, pela prioridade de quem quer entrar.
    cap: fn(u8) -> usize,
    run: Run<K, T>,
}

/// A vez de um trabalho em curso.
pub struct Turn<K: Group, T> {
    crew: Arc<Crew<K, T>>,
    group: K,
    /// O grupo já não conta este trabalho.
    loose: std::cell::Cell<bool>,
}

impl<K: Group, T: Send + 'static> Turn<K, T> {
    /// Deixa de contar para o grupo (uma resposta aberta que já começou a
    /// chegar não diz que o servidor está parado). Segue contando no total.
    pub fn loosen(&self) {
        if !self.loose.replace(true) {
            let mut st = self.crew.lock();
            st.leave(&self.group);
            self.crew.staff(st);
        }
    }
}

impl<K: Group, T> Drop for Turn<K, T> {
    fn drop(&mut self) {
        let mut st = self.crew.lock();
        st.total -= 1;
        if !self.loose.get() {
            st.leave(&self.group);
        }
    }
}

impl<K: Group, T> State<K, T> {
    fn leave(&mut self, group: &K) {
        if let Some(n) = self.running.get_mut(group) {
            *n -= 1;
            if *n == 0 {
                self.running.remove(group);
            }
        }
    }

    /// O próximo que pode começar: maior prioridade; empate, quem chegou
    /// antes.
    fn next(&self, max: usize, cap: fn(u8) -> usize) -> Option<usize> {
        let free = max.saturating_sub(self.total);
        self.waiting
            .iter()
            .enumerate()
            .filter(|(_, w)| {
                let n = self.running.get(&w.group).copied().unwrap_or(0);
                n < free && n < cap(w.prio)
            })
            .max_by(|a, b| a.1.prio.cmp(&b.1.prio).then(b.1.seq.cmp(&a.1.seq)))
            .map(|(i, _)| i)
    }
}

impl<K: Group, T: Send + 'static> Crew<K, T> {
    pub fn new(
        name: &'static str,
        max: usize,
        cap: fn(u8) -> usize,
        run: impl Fn(&Turn<K, T>, T) + Send + Sync + 'static,
    ) -> Arc<Crew<K, T>> {
        Arc::new(Crew {
            st: Mutex::new(State {
                waiting: Vec::new(),
                running: HashMap::new(),
                total: 0,
                idle: 0,
                seq: 0,
                closed: false,
            }),
            cv: Condvar::new(),
            name,
            max,
            cap,
            run: Box::new(run),
        })
    }

    pub fn push(self: &Arc<Self>, group: K, prio: u8, job: T) {
        let mut st = self.lock();
        st.seq += 1;
        let seq = st.seq;
        st.waiting.push(Waiting {
            group,
            prio,
            seq,
            job,
        });
        self.staff(st);
    }

    /// Muda a prioridade dos que esperam (`f` devolve a nova).
    pub fn reprioritize(self: &Arc<Self>, f: impl Fn(&T, u8) -> u8) {
        let mut st = self.lock();
        for w in &mut st.waiting {
            w.prio = f(&w.job, w.prio);
        }
        self.staff(st);
    }

    /// Tira da fila os que ainda não começaram.
    pub fn take_waiting(&self, which: impl Fn(&T) -> bool) -> Vec<T> {
        let mut st = self.lock();
        let (out, kept) = std::mem::take(&mut st.waiting)
            .into_iter()
            .partition(|w| which(&w.job));
        st.waiting = kept;
        let out: Vec<Waiting<K, T>> = out;
        out.into_iter().map(|w| w.job).collect()
    }

    /// Não começa mais nada; as threads acabam quando ficarem livres.
    pub fn close(&self) {
        let mut st = self.lock();
        st.closed = true;
        let dropped = std::mem::take(&mut st.waiting);
        drop(st);
        self.cv.notify_all();
        drop(dropped);
    }

    /// Se há o que começar, acorda uma thread parada ou cria outra.
    fn staff(self: &Arc<Self>, st: MutexGuard<'_, State<K, T>>) {
        if st.closed || st.next(self.max, self.cap).is_none() {
            return;
        }
        let idle = st.idle > 0;
        drop(st);
        if idle {
            self.cv.notify_one();
            return;
        }
        let me = self.clone();
        // Sem thread nova, o trabalho espera por uma das que já existem.
        let _ = std::thread::Builder::new()
            .name(self.name.into())
            .spawn(move || me.work());
    }

    fn work(self: Arc<Self>) {
        loop {
            let mut st = self.lock();
            let (group, job) = loop {
                if st.closed {
                    return;
                }
                if let Some(i) = st.next(self.max, self.cap) {
                    let w = st.waiting.swap_remove(i);
                    break (w.group, w.job);
                }
                st.idle += 1;
                let (g, late) = self
                    .cv
                    .wait_timeout(st, IDLE)
                    .unwrap_or_else(|e| e.into_inner());
                st = g;
                st.idle -= 1;
                if late.timed_out() && st.next(self.max, self.cap).is_none() {
                    return;
                }
            };
            st.total += 1;
            *st.running.entry(group.clone()).or_insert(0) += 1;
            // O fim de um trabalho pode ter aberto vaga para mais de um.
            self.staff(st);
            let turn = Turn {
                crew: self.clone(),
                group,
                loose: false.into(),
            };
            (self.run)(&turn, job);
        }
    }
}

impl<K: Group, T> Crew<K, T> {
    fn lock(&self) -> MutexGuard<'_, State<K, T>> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A mesma divisão para uma lista fechada e threads emprestadas: cada grupo
/// só começa outro item enquanto usa menos vagas do que sobram.
pub struct Share<'a> {
    st: Mutex<Sharing<'a>>,
    cv: Condvar,
    max: usize,
}

struct Sharing<'a> {
    /// (índice, grupo), na ordem.
    waiting: Vec<(usize, &'a str)>,
    running: HashMap<&'a str, usize>,
    total: usize,
}

impl<'a> Share<'a> {
    pub fn new(max: usize, groups: impl Iterator<Item = &'a str>) -> Share<'a> {
        Share {
            st: Mutex::new(Sharing {
                waiting: groups.enumerate().collect(),
                running: HashMap::new(),
                total: 0,
            }),
            cv: Condvar::new(),
            max,
        }
    }

    /// O próximo item, esperando a vez do grupo dele. `None`: acabaram.
    pub fn take(&self) -> Option<(usize, &'a str)> {
        let mut st = self.st.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if st.waiting.is_empty() {
                return None;
            }
            let free = self.max.saturating_sub(st.total);
            let next = st
                .waiting
                .iter()
                .position(|(_, g)| st.running.get(g).copied().unwrap_or(0) < free);
            if let Some(i) = next {
                let got = st.waiting.remove(i);
                *st.running.entry(got.1).or_default() += 1;
                st.total += 1;
                return Some(got);
            }
            st = self.cv.wait(st).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Um item de `group` acabou.
    pub fn done(&self, group: &str) {
        let mut st = self.st.lock().unwrap_or_else(|e| e.into_inner());
        st.total -= 1;
        if let Some(n) = st.running.get_mut(group) {
            *n -= 1;
        }
        drop(st);
        self.cv.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};

    /// Cada trabalho avisa que começou e espera a ordem de acabar.
    type Job = (&'static str, Receiver<()>);

    fn crew(max: usize, cap: fn(u8) -> usize) -> (Arc<Crew<u8, Job>>, Receiver<&'static str>) {
        let (tx, rx) = channel();
        let tx = Mutex::new(tx);
        let c = Crew::new("teste", max, cap, move |_, (name, stop): Job| {
            let _ = tx.lock().unwrap().send(name);
            let _ = stop.recv();
        });
        (c, rx)
    }

    fn job(name: &'static str) -> (Job, Sender<()>) {
        let (tx, rx) = channel();
        ((name, rx), tx)
    }

    const SOON: Duration = Duration::from_millis(200);
    const LONG: Duration = Duration::from_secs(20);

    /// 40 trabalhos presos de um grupo e 40 de outro: um terceiro ainda anda.
    #[test]
    fn stuck_groups_leave_room_for_others() {
        let (c, began) = crew(16, |_| usize::MAX);
        let mut held = Vec::new();
        for g in [1, 2] {
            for _ in 0..40 {
                let (j, stop) = job("preso");
                held.push(stop);
                c.push(g, 9, j);
            }
        }
        // Metade das vagas e metade do resto.
        for _ in 0..12 {
            assert_eq!(began.recv_timeout(LONG), Ok("preso"));
        }
        assert_eq!(began.recv_timeout(SOON), Err(RecvTimeoutError::Timeout));
        let (j, _stop) = job("livre");
        c.push(3, 0, j);
        assert_eq!(began.recv_timeout(LONG), Ok("livre"));
        // Soltos os presos, os que esperavam entram.
        drop(held);
        for _ in 0..68 {
            assert_eq!(began.recv_timeout(LONG), Ok("preso"));
        }
    }

    #[test]
    fn priority_comes_first_and_arrival_after() {
        let (c, began) = crew(2, |_| 1);
        let (j, stop) = job("primeiro");
        c.push(1, 0, j);
        assert_eq!(began.recv_timeout(LONG), Ok("primeiro"));
        let mut held = Vec::new();
        for (n, p) in [("baixa", 0), ("alta a", 3), ("alta b", 3), ("sai", 9)] {
            let (j, s) = job(n);
            held.push(s);
            c.push(1, p, j);
        }
        c.reprioritize(|j, p| if j.0 == "baixa" { 5 } else { p });
        assert_eq!(c.take_waiting(|j| j.0 == "sai").len(), 1);
        drop(stop);
        drop(held);
        for n in ["baixa", "alta a", "alta b"] {
            assert_eq!(began.recv_timeout(LONG), Ok(n));
        }
    }

    #[test]
    fn a_loose_job_leaves_its_group() {
        let (tx, began) = channel();
        let tx = Mutex::new(tx);
        let c = Crew::new(
            "teste",
            8,
            |_| 1,
            move |turn: &Turn<u8, Job>, (n, stop)| {
                turn.loosen();
                turn.loosen();
                let _ = tx.lock().unwrap().send(n);
                let _ = stop.recv();
            },
        );
        let mut held = Vec::new();
        for n in ["a", "b", "c"] {
            let (j, s) = job(n);
            held.push(s);
            c.push(1, 0, j);
        }
        // Soltos, andam ao mesmo tempo: a ordem dos avisos é livre.
        let mut all: Vec<_> = (0..3).map(|_| began.recv_timeout(LONG).ok()).collect();
        all.sort();
        assert_eq!(all, [Some("a"), Some("b"), Some("c")]);
        c.close();
        drop(held);
    }
}
