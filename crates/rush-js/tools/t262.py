"""Driver do test262 oficial para o rush-js.

Uso:
    python -I crates/rush-js/tools/t262.py <raiz do test262> <executor> [filtro...] [--jobs N] [--out arquivo]

`executor` é o binário do exemplo `t262` (cargo build --release -p rush-js
--example t262). Cada trabalhador mantém um executor vivo e manda um teste por
vez; se um teste passa do tempo ou derruba o processo, conta como falha
(TIMEOUT/CRASH) e o executor é reiniciado. Ao fim, imprime a taxa por pasta.
"""
import os
import queue
import subprocess
import sys
import threading
import time
from collections import defaultdict

TIMEOUT = 10.0


def collect(root, filters):
    out = []
    for base in ('test/built-ins', 'test/language', 'test/annexB'):
        for dp, _, fs in os.walk(os.path.join(root, base)):
            for f in fs:
                if not f.endswith('.js') or '_FIXTURE' in f:
                    continue
                rel = os.path.relpath(os.path.join(dp, f), root).replace('\\', '/')
                if filters and not any(x in rel for x in filters):
                    continue
                out.append(rel)
    out.sort()
    return out


class Worker:
    def __init__(self, exe, root):
        self.exe, self.root = exe, root
        self.p = None
        self.q = None

    def start(self):
        self.p = subprocess.Popen([self.exe, self.root], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL, text=True, encoding='utf-8', errors='replace', bufsize=1)
        self.q = queue.Queue()
        p, q = self.p, self.q

        def pump():
            for line in p.stdout:
                q.put(line.rstrip('\n'))
            q.put(None)
        threading.Thread(target=pump, daemon=True).start()

    def run(self, rel):
        if self.p is None or self.p.poll() is not None:
            self.start()
        try:
            self.p.stdin.write(rel + '\n')
            self.p.stdin.flush()
        except OSError:
            self.kill()
            return 'FAIL %s :: CRASH' % rel
        try:
            line = self.q.get(timeout=TIMEOUT)
        except queue.Empty:
            self.kill()
            return 'FAIL %s :: TIMEOUT' % rel
        if line is None:
            self.kill()
            return 'FAIL %s :: CRASH' % rel
        return line

    def kill(self):
        if self.p is not None:
            try:
                self.p.kill()
            except OSError:
                pass
        self.p = None


def main():
    args = sys.argv[1:]
    jobs = os.cpu_count() or 4
    out_path = None
    if '--jobs' in args:
        i = args.index('--jobs'); jobs = int(args[i + 1]); del args[i:i + 2]
    if '--out' in args:
        i = args.index('--out'); out_path = args[i + 1]; del args[i:i + 2]
    root, exe, filters = os.path.abspath(args[0]), os.path.abspath(args[1]), args[2:]
    if not os.path.isfile(exe):
        sys.exit('executor não encontrado: ' + exe)
    tests = collect(root, filters)
    todo = queue.Queue()
    for t in tests:
        todo.put(t)
    results = []
    lock = threading.Lock()
    t0 = time.time()

    def work():
        w = Worker(exe, root)
        while True:
            try:
                rel = todo.get_nowait()
            except queue.Empty:
                break
            r = w.run(rel)
            with lock:
                results.append(r)
                n = len(results)
                if n % 2000 == 0:
                    print('%d/%d (%.0fs)' % (n, len(tests), time.time() - t0), file=sys.stderr, flush=True)
        w.kill()

    ths = [threading.Thread(target=work) for _ in range(jobs)]
    for th in ths:
        th.start()
    for th in ths:
        th.join()
    results.sort(key=lambda r: r.split(' ', 2)[1] if ' ' in r else r)
    if out_path:
        with open(out_path, 'w', encoding='utf-8') as f:
            f.write('\n'.join(results) + '\n')
    by = defaultdict(lambda: [0, 0])
    for r in results:
        parts = r.split(' ', 2)
        rel = parts[1] if len(parts) > 1 else ''
        key = '/'.join(rel.split('/')[1:3])
        by[key][1] += 1
        if r.startswith('PASS'):
            by[key][0] += 1
    tp = sum(v[0] for v in by.values())
    tt = sum(v[1] for v in by.values())
    for k in sorted(by, key=lambda k: by[k][0] - by[k][1]):
        p, t = by[k]
        if p < t:
            print('%-50s %6d/%-6d %5.1f%%' % (k, p, t, 100.0 * p / t))
    print('TOTAL %d/%d (%.1f%%) em %.0fs' % (tp, tt, 100.0 * tp / max(tt, 1), time.time() - t0))


if __name__ == '__main__':
    main()
