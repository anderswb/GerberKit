#!/usr/bin/env python3
"""
Extract raw file listings and header snippets from every .zip under
reference/samples/eval-kits/ (including nested .zip archives) into compact
text dossiers for independent agentic ground-truth labeling.

Does NOT invoke pcb-import or apply any heuristic classification.
"""

import io
import os
import zipfile
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
SAMPLES_ROOT = REPO / "reference" / "samples" / "eval-kits"
DOSSIER_DIR = REPO / "reference" / "samples" / "_dossiers"
DOSSIER_DIR.mkdir(parents=True, exist_ok=True)

TEXT_LIKE_EXTS = {
    ".gbr", ".art", ".gtl", ".gbl", ".gto", ".gbo", ".gts", ".gbs", ".gtp", ".gbp",
    ".gko", ".gm1", ".gm2", ".gm3", ".gm4", ".g1", ".g2", ".g3", ".g4", ".g5", ".g6",
    ".gl2", ".gl3", ".gp1", ".gp2", ".pho", ".gbx", ".top", ".bot", ".smt", ".smb",
    ".sst", ".ssb", ".spt", ".spb", ".oln", ".fab", ".gbrjob",
    ".drl", ".xln", ".exc", ".rou", ".ncd", ".tap", ".xnc", ".txt", ".ipc", ".356",
    ".ipc356", ".rep", ".rpt", ".lst", ".log", ".apr", ".extrep", ".csv", ".pos",
    ".xy", ".mnt", ".mnb", ".md", ".readme", ".inf",
}
SKIP_EXTS = {
    ".pdf", ".png", ".jpg", ".jpeg", ".gif", ".bmp", ".svg", ".step", ".stp",
    ".iges", ".igs", ".dxf", ".dwg", ".pcbdoc", ".schdoc", ".brd", ".dsn",
    ".xlsx", ".xls", ".docx", ".doc", ".pptx", ".exe", ".dll", ".bin", ".hex",
    ".c", ".h", ".py", ".java", ".js", ".html", ".css",
}


def header_preview(data: bytes, max_lines: int = 18) -> list[str]:
    text = data[:4096].decode("latin-1", errors="replace")
    lines = []
    for raw in text.splitlines():
        s = raw.strip()
        if not s:
            continue
        lines.append(s[:140])
        if len(lines) >= max_lines:
            break
    return lines


def dump_zip(zf: zipfile.ZipFile, prefix: str, out_lines: list[str], depth: int = 0):
    entries = [e for e in zf.infolist() if not e.is_dir() and "__MACOSX/" not in e.filename]
    for e in sorted(entries, key=lambda x: x.filename.lower()):
        name = e.filename.replace("\\", "/")
        low = name.lower()
        base = os.path.basename(low)
        ext = os.path.splitext(base)[1]
        full = f"{prefix}{name}"
        if ext == ".zip" and depth < 2:
            out_lines.append(f"\n--- NESTED ZIP: {full} ({e.file_size} B) ---")
            try:
                with zipfile.ZipFile(io.BytesIO(zf.read(e.filename))) as nzf:
                    dump_zip(nzf, f"{full}::", out_lines, depth + 1)
            except Exception as ex:
                out_lines.append(f"  [invalid nested zip: {ex}]")
            continue

        if ext in SKIP_EXTS:
            continue

        out_lines.append(f"FILE: {full} ({e.file_size} B)")
        if ext in TEXT_LIKE_EXTS or ext == "" or (e.file_size < 200_000 and ext not in {".tgz", ".gz", ".tar", ".rar", ".7z"}):
            try:
                data = zf.read(e.filename)
                # Skip binary files (NUL bytes in first 512 bytes)
                if b"\x00" not in data[:512]:
                    for hl in header_preview(data, max_lines=14):
                        out_lines.append(f"  | {hl}")
            except Exception:
                pass


def main():
    zips = sorted(SAMPLES_ROOT.rglob("*.zip"))
    index_lines = []
    for z in zips:
        rel = z.relative_to(SAMPLES_ROOT).as_posix()
        safe = rel.replace("/", "__").replace(".zip", "")
        out_path = DOSSIER_DIR / f"{safe}.txt"
        lines = [f"ARCHIVE: samples/eval-kits/{rel} ({z.stat().st_size // 1024} KB)"]
        try:
            with zipfile.ZipFile(z, "r") as zf:
                dump_zip(zf, "", lines, depth=0)
        except Exception as ex:
            lines.append(f"ERROR opening zip: {ex}")
        out_path.write_text("\n".join(lines) + "\n", encoding="utf-8")
        index_lines.append(f"{rel} -> {out_path.name} ({len(lines)} lines)")
    (DOSSIER_DIR / "_INDEX.txt").write_text("\n".join(index_lines) + "\n", encoding="utf-8")
    print(f"Extracted {len(zips)} dossiers into {DOSSIER_DIR}")


if __name__ == "__main__":
    main()
