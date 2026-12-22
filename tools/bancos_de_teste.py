"""Bancos SQLite dos testes de importação (`apps/rush/src/import/fixtures`).

Tudo inventado. Rode de novo só se mudar o que os testes esperam:

    python tools/bancos_de_teste.py
"""

import shutil
import sqlite3
import tempfile
from pathlib import Path

OUT = Path(__file__).resolve().parent.parent / "apps/rush/src/import/fixtures"
# 2026-01-02 12:00:00 UTC, em segundos.
DAY = 1767355200
CHROME = 11644473600  # de 1601 a 1970


def big(path):
    c = sqlite3.connect(path)
    c.execute("PRAGMA page_size=1024")
    c.execute(
        "CREATE TABLE urls(id INTEGER PRIMARY KEY, url TEXT, visitas INTEGER)"
    )
    for i in range(1, 1501):
        if i == 1401:
            c.execute("ALTER TABLE urls ADD COLUMN nova TEXT")
        url = f"https://exemplo.test/{i}/" + ("x" * 3000 + "/fim" if i % 100 == 0 else "")
        if i <= 1400:
            c.execute("INSERT INTO urls VALUES(?,?,?)", (i, url, -i * 1000))
        else:
            c.execute("INSERT INTO urls VALUES(?,?,?,'depois')", (i, url, -i * 1000))
    c.commit()
    c.close()


def with_wal(tmp, out):
    c = sqlite3.connect(tmp / "w.db")
    c.execute("PRAGMA page_size=512")
    c.execute("PRAGMA journal_mode=WAL")
    c.execute("CREATE TABLE t(id INTEGER PRIMARY KEY, nome TEXT)")
    c.execute("INSERT INTO t VALUES(1,'um')")
    c.commit()
    c.execute("PRAGMA wal_checkpoint(TRUNCATE)")
    c.execute("PRAGMA wal_autocheckpoint=0")
    c.execute("INSERT INTO t VALUES(2,'dois')")
    c.commit()
    c.execute("UPDATE t SET nome='dois mudado' WHERE id=2")
    c.execute("INSERT INTO t VALUES(3,'três')")
    c.commit()
    shutil.copy(tmp / "w.db", out / "wal.db")
    shutil.copy(tmp / "w.db-wal", out / "wal.db-wal")
    c.close()


def wide(path):
    c = sqlite3.connect(path)
    c.execute("PRAGMA encoding='UTF-16le'")
    c.execute("PRAGMA page_size=512")
    c.execute("CREATE TABLE t(id INTEGER PRIMARY KEY, nome TEXT)")
    c.execute("INSERT INTO t VALUES(1,'ação 🦊')")
    c.commit()
    c.close()


def chrome_history(path):
    c = sqlite3.connect(path)
    c.executescript(
        """
CREATE TABLE urls(id INTEGER PRIMARY KEY AUTOINCREMENT,url LONGVARCHAR,title LONGVARCHAR,
  visit_count INTEGER DEFAULT 0 NOT NULL,typed_count INTEGER DEFAULT 0 NOT NULL,
  last_visit_time INTEGER NOT NULL,hidden INTEGER DEFAULT 0 NOT NULL);
CREATE TABLE visits(id INTEGER PRIMARY KEY AUTOINCREMENT,url INTEGER NOT NULL,
  visit_time INTEGER NOT NULL,from_visit INTEGER,transition INTEGER DEFAULT 0 NOT NULL,
  segment_id INTEGER,visit_duration INTEGER DEFAULT 0 NOT NULL);
"""
    )
    end = 0x30000000  # começo e fim da cadeia de redirecionamentos
    urls = [
        (1, "https://noticias.test/", "Notícias de hoje", 0),
        (2, "https://receitas.test/bolo", "Bolo de fubá", 0),
        (3, "https://anuncio.test/quadro", "Quadro", 1),
        (4, "https://curto.test/a", "", 0),
        (5, "chrome://settings/", "Configurações", 0),
    ]
    for i, u, t, h in urls:
        c.execute("INSERT INTO urls VALUES(?,?,?,1,0,0,?)", (i, u, t, h))
    visits = [
        (1, 0, end | 1),
        (1, 60, end | 8),  # recarregou: conta uma vez
        (1, 86400, end),
        (2, 3600, end),
        (3, 3600, end | 3),  # quadro
        (4, 3600, 0x10000000),  # redirecionou: não é o fim da cadeia
        (5, 3700, end),
    ]
    for u, dt, tr in visits:
        t = (DAY + dt + CHROME) * 1_000_000
        c.execute("INSERT INTO visits(url,visit_time,transition) VALUES(?,?,?)", (u, t, tr))
    c.commit()
    c.close()


def firefox_places(path):
    c = sqlite3.connect(path)
    c.executescript(
        """
CREATE TABLE moz_places(id INTEGER PRIMARY KEY, url LONGVARCHAR, title LONGVARCHAR,
  rev_host LONGVARCHAR, visit_count INTEGER DEFAULT 0, hidden INTEGER DEFAULT 0 NOT NULL,
  typed INTEGER DEFAULT 0 NOT NULL, frecency INTEGER DEFAULT -1 NOT NULL,
  last_visit_date INTEGER, guid TEXT);
CREATE TABLE moz_historyvisits(id INTEGER PRIMARY KEY, from_visit INTEGER, place_id INTEGER,
  visit_date INTEGER, visit_type INTEGER, session INTEGER);
CREATE TABLE moz_bookmarks(id INTEGER PRIMARY KEY, type INTEGER, fk INTEGER DEFAULT NULL,
  parent INTEGER, position INTEGER, title LONGVARCHAR, keyword_id INTEGER, folder_type TEXT,
  dateAdded INTEGER, lastModified INTEGER, guid TEXT);
"""
    )
    for i, u, t, h in [
        (1, "https://raposa.test/", "Raposa", 0),
        (2, "https://musica.test/", "Música", 0),
        (3, "https://quadro.test/", None, 1),
        (4, "place:sort=8", "Mais visitados", 0),
    ]:
        c.execute("INSERT INTO moz_places(id,url,title,hidden) VALUES(?,?,?,?)", (i, u, t, h))
    for p, dt, k in [(1, 0, 1), (2, 100, 2), (3, 100, 4)]:
        c.execute(
            "INSERT INTO moz_historyvisits(place_id,visit_date,visit_type) VALUES(?,?,?)",
            (p, (DAY + dt) * 1_000_000, k),
        )
    us = DAY * 1_000_000
    for row in [
        (1, 2, None, 0, 0, "", "root________"),
        (2, 2, None, 1, 0, "menu", "menu________"),
        (3, 2, None, 1, 1, "toolbar", "toolbar_____"),
        (4, 2, None, 1, 2, "tags", "tags________"),
        (5, 2, None, 1, 3, "unfiled", "unfiled_____"),
        (6, 1, 2, 3, 1, "Música", "aaaaaaaaaaaa"),
        (7, 2, None, 3, 0, "Trabalho", "bbbbbbbbbbbb"),
        (8, 1, 1, 7, 0, "Raposa", "cccccccccccc"),
        (9, 3, None, 3, 2, None, "dddddddddddd"),
        (10, 1, 4, 2, 0, "Mais visitados", "eeeeeeeeeeee"),
        (11, 2, None, 4, 0, "etiqueta", "ffffffffffff"),
        (12, 1, 1, 11, 0, None, "gggggggggggg"),
    ]:
        i, ty, fk, par, pos, t, g = row
        c.execute(
            "INSERT INTO moz_bookmarks(id,type,fk,parent,position,title,dateAdded,guid)"
            " VALUES(?,?,?,?,?,?,?,?)",
            (i, ty, fk, par, pos, t, us, g),
        )
    c.commit()
    c.close()


def main():
    OUT.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as t:
        tmp = Path(t)
        for name, make in [
            ("grande.db", big),
            ("utf16.db", wide),
            ("chrome.db", chrome_history),
            ("firefox.db", firefox_places),
        ]:
            make(tmp / name)
            shutil.copy(tmp / name, OUT / name)
        with_wal(tmp, OUT)


if __name__ == "__main__":
    main()
