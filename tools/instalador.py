"""Monta o instalador do Rush (um executável só, por usuário, sem administrador).

    python tools/instalador.py                     compila em release e gera
                                                   target/instalador/rush-<versão>-setup.exe
    python tools/instalador.py --perfil debug      usa o build de desenvolvimento
    python tools/instalador.py --sem-compilar      só empacota o que já existe
    python tools/instalador.py --conferir          instala, atualiza e remove num diretório
                                                   temporário, com o registro simulado

O instalador é o `rush-setup.exe` (apps/rush-setup) com os arquivos colados no
fim. Nada é baixado e nenhuma ferramenta de fora é usada.
"""

import argparse
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

RAIZ = Path(__file__).resolve().parent.parent
SAIDA = RAIZ / "target" / "instalador"


def versao():
    t = (RAIZ / "Cargo.toml").read_text(encoding="utf-8")
    return re.search(r'^version = "([^"]+)"', t, re.M).group(1)


def compilar(perfil, tarefas):
    cmd = ["cargo", "build", "-p", "rush", "-p", "rush-setup"]
    if perfil == "release":
        cmd.append("--release")
    if tarefas:
        cmd += ["-j", str(tarefas)]
    subprocess.run(cmd, cwd=RAIZ, check=True)


def montar(perfil):
    bins = RAIZ / "target" / perfil
    SAIDA.mkdir(parents=True, exist_ok=True)
    destino = SAIDA / f"rush-{versao()}-setup.exe"
    with tempfile.TemporaryDirectory(prefix="rush-pacote-") as t:
        t = Path(t)
        shutil.copy2(bins / "rush.exe", t)
        for f in ("LICENSE", "THIRD_PARTY_NOTICES.md"):
            shutil.copy2(RAIZ / f, t)
        shutil.copytree(RAIZ / "licenses", t / "licenses")
        subprocess.run([bins / "rush-setup.exe", "--pack", t, destino], check=True)
    print(f"{destino}: {destino.stat().st_size / 1e6:.1f} MB")
    return destino


def arvore(d):
    return sorted(str(p.relative_to(d)).replace("\\", "/") for p in d.rglob("*") if p.is_file())


def conferir(setup):
    """Instalar, atualizar e remover de verdade, fora das pastas do usuário."""
    base = Path(tempfile.mkdtemp(prefix="rush-confere-"))
    try:
        dir_, menu, reg = base / "Rush com espaço", base / "atalhos", base / "registro.reg"
        env = dict(os.environ, RUSH_REG_DUMP=str(reg), RUSH_PROFILE=str(base / "perfil"))
        args = [setup, "--silent", "--dir", dir_, "--atalhos", menu]
        for vez in ("instalar", "atualizar"):
            subprocess.run(args, env=env, check=True)
            texto = reg.read_text(encoding="utf-16")
            assert (dir_ / "rush.exe").is_file(), vez
            assert "RegisteredApplications" in texto and "--open-url" in texto, vez
            assert "UserChoice" not in texto, vez
        shutil.copy2(reg, SAIDA / "registro-exemplo.reg")
        print("instalado:", *arvore(dir_), *arvore(menu), sep="\n  ")
        r = subprocess.run([dir_ / "rush.exe", "--icon-sheet", base / "icones"], env=env,
                           capture_output=True)
        assert r.returncode == 0, "o programa instalado não rodou"
        # O instalador cortado é recusado sem mexer em nada.
        ruim = base / "cortado.exe"
        b = bytearray(setup.read_bytes())
        b[-100] ^= 0xFF
        ruim.write_bytes(b)
        antes = arvore(dir_)
        r = subprocess.run([ruim, *args[1:]], env=env, capture_output=True)
        assert r.returncode == 1 and arvore(dir_) == antes, "aceitou um pacote estragado"
        with subprocess.Popen([dir_ / "desinstalar.exe", "--uninstall", "--silent"], env=env) as p:
            assert p.wait() == 0
        fim = time.time() + 20
        while dir_.exists() and time.time() < fim:
            time.sleep(0.2)
        assert not dir_.exists(), f"sobrou: {arvore(dir_)}"
        assert not arvore(menu), "sobraram atalhos"
        texto = reg.read_text(encoding="utf-16")
        assert "[" not in texto, "sobrou registro:\n" + texto
        print("instalar, atualizar, recusar pacote estragado e remover: certo")
    finally:
        shutil.rmtree(base, ignore_errors=True)


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    p.add_argument("--perfil", choices=["release", "debug"], default="release")
    p.add_argument("--sem-compilar", action="store_true")
    p.add_argument("--conferir", action="store_true")
    p.add_argument("-j", type=int, dest="tarefas")
    a = p.parse_args()
    if os.name != "nt":
        sys.exit("só no Windows")
    if not a.sem_compilar:
        compilar(a.perfil, a.tarefas)
    setup = montar(a.perfil)
    if a.conferir:
        conferir(setup)


if __name__ == "__main__":
    main()
