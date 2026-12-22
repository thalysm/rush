#!/usr/bin/env python3
"""Gera o logo do Rush: um pássaro rompendo as ondas de Mach.

    python tools/logo.py [--conferir pasta]

Saídas:
* `rush-logo.svg`: o desenho completo (duas ondas), de 40 px para cima;
* `rush-logo-pequeno.svg`: uma onda só, pássaro e vãos maiores, para a barra
  lateral e os ícones de até 32 px;
* `apps/rush/rush.ico`: ícone do Windows (16 a 256 px), que escolhe o desenho
  certo para cada tamanho.

Os vetores saem recortados em curvas de Bézier, sem máscara nem filtro, para
qualquer programa abrir igual. Requer numpy, shapely e Pillow.
"""
import argparse
import io
import math
import pathlib
import struct

import numpy as np
from PIL import Image, ImageDraw
from shapely import affinity
from shapely.geometry import LineString, Point, Polygon
from shapely.ops import unary_union

RAIZ = pathlib.Path(__file__).resolve().parent.parent
MARGEM = 14.0

# Contornos do pássaro: (ponto inicial, [curvas cúbicas ou retas]).
ASA = ((36, 50), [
    (180, 62, 282, 104, 342, 164), (349, 171, 349, 180, 342, 187), (286, 238),
    (279, 244, 270, 245, 262, 241), (166, 194, 88, 132, 36, 50)])
CORPO = ((490, 160), [
    (462, 142, 430, 136, 402, 142), (386, 122, 362, 118, 342, 130), (372, 164),
    (379, 172, 379, 184, 371, 192), (296, 262), (288, 270, 275, 272, 264, 267),
    (228, 252), (156, 274, 94, 312, 54, 366), (172, 344),
    (180, 343, 185, 350, 182, 357), (126, 474), (250, 446, 332, 376, 376, 298),
    (400, 255, 408, 220, 434, 196), (450, 182, 468, 172, 490, 160)])

ROSA, VERMELHO, FOGO, BRASA = "#FF1493", "#FF1F3D", "#FF4D00", "#FF9A1F"


def contorno(forma, n=48):
    p, pts = np.array(forma[0], float), [forma[0]]
    for seg in forma[1]:
        if len(seg) == 2:
            q = np.array(seg, float)
            pts.append(tuple(q))
        else:
            a, b, q = (np.array(seg[i:i + 2], float) for i in (0, 2, 4))
            for t in np.linspace(0, 1, n + 1)[1:]:
                u = 1 - t
                pts.append(tuple(u**3 * p + 3 * u * u * t * a + 3 * u * t * t * b + t**3 * q))
        p = q
    return Polygon(pts)


def lua(cx, cy, fora, dentro, ang, abre):
    """Círculo menos outro deslocado na direção do voo: onda que se afina."""
    d = fora - dentro + abre
    return Point(cx, cy).buffer(fora, 256).difference(
        Point(cx + d * math.cos(ang), cy + d * math.sin(ang)).buffer(dentro, 256))


def desenho(pequeno):
    """Camadas (polígono, cor inicial, cor final, eixo do degradê)."""
    asa, corpo = contorno(ASA), contorno(CORPO)
    if pequeno:
        esc, dx, dy, vao = 0.82, 122, -16, 20
        ondas = [(lua(206, 306, 206, 178, -0.66, 50), ROSA, FOGO)]
        # Vão maior entre asa e corpo: a 16 px ele some com o do original.
        asa = affinity.translate(asa, -9, -8)
    else:
        esc, dx, dy, vao = 0.74, 156, 20, 13
        ondas = [(lua(222, 290, 206, 184, -0.62, 56), ROSA, VERMELHO),
                 (lua(246, 274, 158, 140, -0.62, 46), VERMELHO, FOGO)]
    por = lambda g: affinity.translate(affinity.scale(g, esc, esc, origin=(0, 0)), dx, dy)
    asa, corpo = por(asa), por(corpo)
    ar = unary_union([asa, corpo]).buffer(vao, 64)
    camadas = []
    for onda, a, b in ondas:
        g = onda.difference(ar)
        partes = list(getattr(g, "geoms", [g]))
        # Lascas soltas do recorte viram sujeira em tamanho pequeno.
        grandes = [q for q in partes if q.area > 0.04 * g.area]
        # Pontas levemente arredondadas.
        g = unary_union(grandes).buffer(-1.5, 32).buffer(1.5, 32)
        camadas.append((g, a, b))
    camadas += [(asa, BRASA, FOGO), (corpo, BRASA, FOGO)]
    # Centra e preenche o quadrado de 512.
    x0, y0, x1, y1 = unary_union([c[0] for c in camadas]).bounds
    k = (512 - 2 * MARGEM) / max(x1 - x0, y1 - y0)
    tx, ty = 256 - k * (x0 + x1) / 2, 256 - k * (y0 + y1) / 2
    return [(affinity.affine_transform(g, [k, 0, 0, k, tx, ty]), a, b) for g, a, b in camadas]


# ------------------------------------------------- pontos → curvas (Schneider)

def bez(c, t):
    u = 1 - t
    return (u**3)[:, None] * c[0] + (3 * u * u * t)[:, None] * c[1] \
        + (3 * u * t * t)[:, None] * c[2] + (t**3)[:, None] * c[3]


def ajusta(p, t1, t2, tol):
    d = np.linalg.norm(p[-1] - p[0])
    if len(p) == 2:
        return [[p[0], p[0] + t1 * d / 3, p[1] + t2 * d / 3, p[1]]]
    u = np.r_[0, np.cumsum(np.linalg.norm(np.diff(p, axis=0), axis=1))]
    u /= u[-1]
    for _ in range(6):
        v = 1 - u
        a1, a2 = (3 * v * v * u)[:, None] * t1, (3 * v * u * u)[:, None] * t2
        r = p - bez([p[0], p[0], p[-1], p[-1]], u)
        m = np.array([[np.sum(a1 * a1), np.sum(a1 * a2)], [np.sum(a1 * a2), np.sum(a2 * a2)]])
        try:
            e, f = np.linalg.solve(m, [np.sum(a1 * r), np.sum(a2 * r)])
        except np.linalg.LinAlgError:
            e = f = d / 3
        if e < 1e-3 * d or f < 1e-3 * d:
            e = f = d / 3
        c = [p[0], p[0] + t1 * e, p[-1] + t2 * f, p[-1]]
        dist = np.linalg.norm(bez(c, u) - p, axis=1)
        i = int(np.argmax(dist))
        if dist[i] < tol:
            return [c]
        d1 = 3 * ((1 - u)**2)[:, None] * (c[1] - c[0]) + (6 * (1 - u) * u)[:, None] * (c[2] - c[1]) \
            + 3 * (u * u)[:, None] * (c[3] - c[2])
        u = np.clip(u - np.sum((bez(c, u) - p) * d1, 1) / np.maximum(np.sum(d1 * d1, 1), 1e-9), 0, 1)
        if np.any(np.diff(u) < 0):
            break
    i = min(max(i, 1), len(p) - 2)
    t = p[i - 1] - p[i + 1]
    t = t / np.linalg.norm(t)
    return ajusta(p[:i + 1], t1, t, tol) + ajusta(p[i:], -t, t2, tol)


def caminho(g, tol=0.12):
    d = []
    for pol in getattr(g, "geoms", [g]):
        for anel in [pol.exterior, *pol.interiors]:
            p = np.array(LineString(anel.coords).simplify(0.01).coords)[:-1]
            a = p - np.roll(p, 1, 0)
            b = np.roll(p, -1, 0) - p
            la, lb = np.linalg.norm(a, axis=1), np.linalg.norm(b, axis=1)
            cos = np.sum(a * b, 1) / (la * lb)
            # Quina: vira mais de 20 graus; ou emenda entre reta e curva.
            quina = np.flatnonzero((cos < math.cos(math.radians(20)))
                                   | (np.maximum(la, lb) > 12 * np.minimum(la, lb)) & (np.maximum(la, lb) > 20))
            if len(quina) == 0:
                quina = np.array([0])
            p = np.roll(p, -quina[0], 0)
            q = [*(quina - quina[0]), len(p)]
            p = np.vstack([p, p[:1]])
            d.append(f"M{p[0][0]:.1f} {p[0][1]:.1f}")
            for i, j in zip(q, q[1:]):
                s = p[i:j + 1]
                if len(s) == 2:
                    d.append(f"L{s[1][0]:.1f} {s[1][1]:.1f}")
                    continue
                un = lambda v: v / np.linalg.norm(v)
                for c in ajusta(s, un(s[1] - s[0]), un(s[-2] - s[-1]), tol):
                    d.append("C" + " ".join(f"{x:.1f} {y:.1f}" for x, y in c[1:]))
            d.append("Z")
    return "".join(d)


def eixo(g):
    x0, y0, x1, y1 = g.bounds
    return x0, y0, x1, y1


def svg(camadas, nome):
    formas, defs = [], []
    # Asa e corpo dividem o mesmo degradê: uma luz só no pássaro inteiro.
    passaro = unary_union([camadas[-1][0], camadas[-2][0]])
    for i, (g, a, b) in enumerate(camadas):
        ave = i >= len(camadas) - 2
        gid = f"rush-{nome}-{'ave' if ave else i}"
        formas.append(f'<path d="{caminho(g)}" fill="url(#{gid})"/>')
        if ave and i == len(camadas) - 1:
            continue
        x0, y0, x1, y1 = eixo(passaro if ave else g)
        pts = (x1, y0, x0, y1) if ave else (x0, y0, x1, y1)
        defs.append('<linearGradient id="{}" x1="{:.0f}" y1="{:.0f}" x2="{:.0f}" y2="{:.0f}" gradientUnits="userSpaceOnUse">'
                    '\n<stop offset="0" stop-color="{}"/>\n<stop offset="1" stop-color="{}"/>\n</linearGradient>'.format(gid, *pts, a, b))
    return ('<svg width="512" height="512" viewBox="0 0 512 512" fill="none" xmlns="http://www.w3.org/2000/svg">\n'
            + "\n".join(formas) + "\n<defs>\n" + "\n".join(defs) + "\n</defs>\n</svg>\n")


def raster(camadas, px):
    n = px * max(4, 512 // px)
    k = n / 512
    img = np.zeros((n, n, 4), float)
    passaro = unary_union([camadas[-1][0], camadas[-2][0]])
    yy, xx = np.mgrid[0:n, 0:n] / k
    for i, (g, a, b) in enumerate(camadas):
        ave = i >= len(camadas) - 2
        x0, y0, x1, y1 = eixo(passaro if ave else g)
        p, q = (np.array([x1, y0]), np.array([x0, y1])) if ave else (np.array([x0, y0]), np.array([x1, y1]))
        d = q - p
        t = np.clip(((xx - p[0]) * d[0] + (yy - p[1]) * d[1]) / (d @ d), 0, 1)[..., None]
        ca, cb = (np.array([int(c[j:j + 2], 16) for j in (1, 3, 5)], float) for c in (a, b))
        m = Image.new("L", (n, n))
        for pol in getattr(g, "geoms", [g]):
            ImageDraw.Draw(m).polygon([(x * k, y * k) for x, y in pol.exterior.coords], fill=255)
        on = np.array(m) > 0
        img[on] = np.dstack([ca + (cb - ca) * t, np.full((n, n), 255.0)])[on]
    # Reduz com alfa multiplicado, para a borda não escurecer.
    f = n // px
    al = img[..., 3:] / 255
    pm = np.concatenate([img[..., :3] * al, img[..., 3:]], 2).reshape(px, f, px, f, 4).mean((1, 3))
    al = pm[..., 3:] / 255
    rgb = np.where(al > 0, pm[..., :3] / np.maximum(al, 1e-6), 0)
    return Image.fromarray(np.concatenate([rgb, pm[..., 3:]], 2).round().clip(0, 255).astype("uint8"), "RGBA")


def ico(imgs):
    corpo, tab, pos = b"", b"", 6 + 16 * len(imgs)
    for im in imgs:
        b = io.BytesIO()
        im.save(b, "PNG", optimize=True)
        b = b.getvalue()
        lado = im.width % 256
        tab += struct.pack("<BBBBHHII", lado, lado, 0, 0, 1, 32, len(b), pos + len(corpo))
        corpo += b
    return struct.pack("<HHH", 0, 1, len(imgs)) + tab + corpo


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--conferir", type=pathlib.Path, help="grava também um PNG por tamanho nesta pasta")
    a = ap.parse_args()
    grande, pequeno = desenho(False), desenho(True)
    (RAIZ / "rush-logo.svg").write_text(svg(grande, "g"), encoding="utf-8", newline="\n")
    (RAIZ / "rush-logo-pequeno.svg").write_text(svg(pequeno, "p"), encoding="utf-8", newline="\n")
    imgs = [raster(pequeno if px <= 32 else grande, px) for px in (16, 20, 24, 32, 40, 48, 64, 128, 256)]
    (RAIZ / "apps/rush/rush.ico").write_bytes(ico(imgs))
    if a.conferir:
        a.conferir.mkdir(parents=True, exist_ok=True)
        for im in imgs:
            im.save(a.conferir / f"{im.width}.png")


if __name__ == "__main__":
    main()
