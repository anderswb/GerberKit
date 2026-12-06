#!/usr/bin/env python3
"""
Repackage raw vendor archives under reference/samples/eval-kits/ into clean,
drag-and-drop manufacturing-only .zip files under reference/samples/packages/.

Each output .zip contains ONLY manufacturing files (Gerber, Excellon drill/rout,
IPC-D-356, .gbrjob, Pick-and-Place, and EDA companion param files) plus a tiny
`_package_info.json` identifier, with all CAD design files, PDFs, STEP, BOMs,
and source code stripped out.

Naming convention:
  <VENDOR>_<FORMATS>_<BOARD_NAME>.zip
  e.g.
    TI_GERBER_NCDRILL_LAUNCHXL-CC1352P_SWRC349.zip
    TI_GERBER_NCDRILL_IPC356_SK-AM62B_SPRM860A.zip
    TI_ODB_SK-AM62B_SPRM860A.zip
    ADI_GERBER_NCDRILL_DC1900A.zip
    OSHW_GERBER_NCDRILL_kicad_hackrf_one.zip

Also extracts standalone ODB++ archives (.tgz / matrix trees) into
`<VENDOR>_ODB_<BOARD_NAME>.zip`, updates `tests/corpus/**/*.json` to point
directly at the new clean zips, and generates `docs/SAMPLE_PACKAGES.md`.
"""

import argparse
import io
import json
import os
import re
import tarfile
import zipfile
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
REF_DIR = REPO / "reference"
CORPUS_DIR = REPO / "tests" / "corpus"
EVAL_KITS_DIR = REF_DIR / "samples" / "eval-kits"
OUT_DIR = REF_DIR / "samples" / "packages"
DOC_PATH = REPO / "docs" / "SAMPLE_PACKAGES.md"

DESIGN_OR_JUNK_EXTS = {
    ".pdf", ".png", ".jpg", ".jpeg", ".gif", ".bmp", ".svg", ".step", ".stp",
    ".iges", ".igs", ".dxf", ".dwg", ".pcbdoc", ".schdoc", ".brd", ".dsn",
    ".kicad_pcb", ".kicad_sch", ".kicad_pro", ".kicad_prl", ".kicad_mod",
    ".xlsx", ".xls", ".docx", ".doc", ".pptx", ".exe", ".dll", ".bin", ".hex",
    ".c", ".h", ".cpp", ".py", ".java", ".js", ".ts", ".html", ".css", ".md",
    ".zip", ".tgz", ".gz", ".tar", ".rar", ".7z", ".odb", ".olb", ".lib",
    ".prjpcb", ".outjob", ".intlib", ".pcblib", ".schlib", ".opj", ".asc",
}

KEEP_EXTS = {
    ".gbr", ".ger", ".art", ".pho", ".gbx", ".gbrjob",
    ".gtl", ".gbl", ".gts", ".gbs", ".gto", ".gbo", ".gtp", ".gbp",
    ".gko", ".gm1", ".gm2", ".gm3", ".gm4", ".gm5", ".gm6", ".gm7", ".gm8",
    ".gm9", ".gm10", ".gm11", ".gm12", ".gm13", ".gm14", ".gm15", ".gm16", ".gm18",
    ".g1", ".g2", ".g3", ".g4", ".g5", ".g6", ".g7", ".g8", ".g9", ".g10",
    ".gp1", ".gp2", ".gp3", ".gp4", ".gl1", ".gl2", ".gl3", ".gl4",
    ".gd1", ".gd2", ".gg1", ".gg2", ".gdd", ".gpt", ".gpb", ".gml", ".mil",
    ".cmp", ".sol", ".stc", ".sts", ".plc", ".pls", ".crc", ".crs", ".dim", ".oln",
    ".top", ".bot", ".smt", ".smb", ".sst", ".ssb", ".spt", ".spb", ".ast", ".asb",
    ".drl", ".drd", ".xln", ".xnc", ".exc", ".rou", ".ncd", ".tap", ".cnc",
    ".ipc", ".356", ".d356", ".ipc356",
    ".txt", ".csv", ".pos", ".xy", ".mnt", ".mnb",
    ".rep", ".lst", ".apr", ".apr_lib", ".drr", ".extrep", ".ldp", ".rul", ".log",
}


def norm(p: str) -> str:
    return p.replace("\\", "/").strip("/")


def extract_zip_entries(archive_path: Path, nested_path: str | None) -> list[tuple[str, bytes]]:
    data = archive_path.read_bytes()
    if not nested_path or not nested_path.strip():
        return read_zip_bytes(data, None)

    segments = [s.strip() for s in nested_path.split("::") if s.strip()]
    for idx, seg in enumerate(segments):
        is_last = idx + 1 == len(segments)
        nseg = norm(seg)
        if nseg.lower().endswith(".zip"):
            data = extract_single_entry(data, nseg)
            if is_last:
                return read_zip_bytes(data, None)
        else:
            return read_zip_bytes(data, nseg)
    return read_zip_bytes(data, None)


def extract_single_entry(zip_bytes: bytes, target: str) -> bytes:
    tlow = target.lower()
    with zipfile.ZipFile(io.BytesIO(zip_bytes)) as zf:
        for info in zf.infolist():
            if info.is_dir():
                continue
            n = norm(info.filename)
            if n.lower() == tlow or n.lower().endswith("/" + tlow):
                return zf.read(info.filename)
    raise FileNotFoundError(f"nested entry not found: {target}")


def read_zip_bytes(zip_bytes: bytes, prefix: str | None) -> list[tuple[str, bytes]]:
    pfx_low = (prefix.lower() + "/") if prefix else None
    out = []
    with zipfile.ZipFile(io.BytesIO(zip_bytes)) as zf:
        for info in zf.infolist():
            if info.is_dir():
                continue
            raw_name = norm(info.filename)
            if not raw_name or "__MACOSX/" in raw_name:
                continue
            if pfx_low:
                if raw_name.lower().startswith(pfx_low):
                    rel = raw_name[len(pfx_low):]
                else:
                    continue
            else:
                rel = raw_name
            if not rel:
                continue
            out.append((rel, zf.read(info.filename)))
    return out


def is_mfg_file(rel: str, content: bytes, manifest_paths_low: set[str]) -> bool:
    rlow = norm(rel).lower()
    base = rlow.rsplit("/", 1)[-1]
    ext = os.path.splitext(base)[1]
    if ext in DESIGN_OR_JUNK_EXTS:
        return False
    # Always keep any file explicitly referenced in the corpus manifest (unless it's a PDF/design junk file)
    if rlow in manifest_paths_low or any(mp.endswith("/" + base) or mp == base for mp in manifest_paths_low):
        return True
    if ext in KEEP_EXTS:
        # Exclude Altium binary .DRL
        if ext == ".drl" and b"\x00" in content[:256]:
            return False
        return True
    return False


def format_tags_from_manifest(manifest: dict) -> list[str]:
    tags = []
    kinds = {f.get("kind") for f in manifest.get("files", [])}
    summary = manifest.get("board_summary", {})
    if "Gerber" in kinds or summary.get("copper_layers", 0) > 0:
        tags.append("GERBER")
    if "NcDrill" in kinds or "NcRout" in kinds or summary.get("has_drill"):
        tags.append("NCDRILL")
    if "NetlistIpc356" in kinds or summary.get("has_ipc356"):
        tags.append("IPC356")
    return tags or ["MFG"]


def repackage_corpus_boards(update_manifests: bool):
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    records = []

    for jp in sorted(CORPUS_DIR.rglob("*.json")):
        if jp.name == "schema.json":
            continue
        manifest = json.loads(jp.read_text(encoding="utf-8"))
        board_id = manifest["id"]
        vendor, board_name = board_id.split("/", 1) if "/" in board_id else ("misc", board_id)
        vendor_upper = vendor.upper()
        eda = manifest.get("eda_tool") or "Unknown"
        eda_tag = re.sub(r"[^A-Za-z0-9]", "", eda).upper()
        for pfx in [eda.lower() + "_", eda_tag.lower() + "_"]:
            if board_name.lower().startswith(pfx):
                board_name = board_name[len(pfx):]
                break
        tags = format_tags_from_manifest(manifest)
        clean_name = f"{vendor_upper}_{eda_tag}_{'_'.join(tags)}_{board_name}.zip"
        clean_name = re.sub(r"[^A-Za-z0-9._-]", "_", clean_name)

        src_archive = REF_DIR / manifest["archive"]
        if not src_archive.exists():
            print(f"SKIP (missing source): {board_id}")
            continue

        entries = extract_zip_entries(src_archive, manifest.get("nested_path"))
        manifest_paths_low = {norm(f["path"]).lower() for f in manifest.get("files", [])}

        # Filter to manufacturing files only
        kept = [(rel, data) for rel, data in entries if is_mfg_file(rel, data, manifest_paths_low)]
        if not kept:
            print(f"WARN (0 mfg files): {board_id}")
            continue

        # Strip common leading folder prefix if all kept files share one
        parts_list = [norm(r).split("/") for r, _ in kept]
        common_prefix = ""
        while all(len(p) > 1 for p in parts_list) and len({p[0] for p in parts_list}) == 1:
            common_prefix += parts_list[0][0] + "/"
            parts_list = [p[1:] for p in parts_list]

        out_zip = OUT_DIR / clean_name
        pkg_info = {
            "corpus_id": board_id,
            "vendor": vendor_upper,
            "eda_tool": manifest.get("eda_tool", "Unknown"),
            "formats": tags,
            "source_archive": manifest["archive"],
            "source_nested_path": manifest.get("nested_path"),
            "file_count": len(kept),
        }

        with zipfile.ZipFile(out_zip, "w", compression=zipfile.ZIP_DEFLATED) as ozf:
            ozf.writestr("_package_info.json", json.dumps(pkg_info, indent=2) + "\n")
            for (rel, data), pparts in zip(kept, parts_list):
                new_rel = "/".join(pparts)
                ozf.writestr(new_rel, data)

        if update_manifests:
            kept_rels_low = {"/".join(pparts).lower() for pparts in parts_list}
            manifest["archive"] = f"samples/packages/{clean_name}"
            manifest["nested_path"] = None
            if common_prefix:
                cp_low = common_prefix.lower()
                for f in manifest.get("files", []):
                    fp = norm(f["path"])
                    if fp.lower().startswith(cp_low):
                        f["path"] = fp[len(common_prefix):]
            manifest["files"] = [
                f for f in manifest.get("files", [])
                if f.get("include") or norm(f["path"]).lower() in kept_rels_low
            ]
            jp.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")

        records.append({
            "zip": clean_name,
            "corpus_id": board_id,
            "vendor": vendor_upper,
            "eda_tool": manifest.get("eda_tool", "Unknown"),
            "formats": ", ".join(tags),
            "files": len(kept),
            "size_kb": max(1, out_zip.stat().st_size // 1024),
            "source": manifest["archive"] if not update_manifests else pkg_info["source_archive"],
        })

    return records


def extract_odb_packages():
    """Extract standalone ODB++ archives (.tgz containing matrix/matrix) from eval-kits."""
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    odb_records = []
    if not EVAL_KITS_DIR.exists():
        return odb_records

    seen = set()
    for zp in sorted(EVAL_KITS_DIR.rglob("*.zip")):
        rel_z = zp.relative_to(EVAL_KITS_DIR).as_posix()
        vendor = "TI" if rel_z.startswith("ti/") else ("ADI" if rel_z.startswith("adi/") else "OSHW")
        board_stem = zp.stem
        try:
            with zipfile.ZipFile(zp) as zf:
                for info in zf.infolist():
                    if info.is_dir():
                        continue
                    low = info.filename.lower()
                    if not (low.endswith(".tgz") or low.endswith(".tar.gz")):
                        continue
                    raw = zf.read(info.filename)
                    try:
                        with tarfile.open(fileobj=io.BytesIO(raw), mode="r:gz") as tf:
                            members = [m for m in tf.getmembers() if m.isfile()]
                            if not any(m.name.lower().endswith("/matrix/matrix") or m.name.lower() == "matrix/matrix" for m in members):
                                continue
                            inner_stem = Path(info.filename).stem
                            if inner_stem.endswith(".tar"):
                                inner_stem = inner_stem[:-4]
                            clean_name = re.sub(r"[^A-Za-z0-9._-]", "_", f"{vendor}_ODB_{board_stem}_{inner_stem}.zip")
                            if clean_name.lower() in seen:
                                continue
                            seen.add(clean_name.lower())
                            out_zip = OUT_DIR / clean_name
                            pkg_info = {
                                "vendor": vendor,
                                "formats": ["ODB++"],
                                "source_archive": f"samples/eval-kits/{rel_z}",
                                "source_entry": info.filename,
                                "file_count": len(members),
                            }
                            with zipfile.ZipFile(out_zip, "w", compression=zipfile.ZIP_DEFLATED) as ozf:
                                ozf.writestr("_package_info.json", json.dumps(pkg_info, indent=2) + "\n")
                                for m in members:
                                    fobj = tf.extractfile(m)
                                    if fobj is not None:
                                        ozf.writestr(norm(m.name), fobj.read())
                            odb_records.append({
                                "zip": clean_name,
                                "corpus_id": f"{vendor.lower()}/{board_stem} (ODB++)",
                                "vendor": vendor,
                                "eda_tool": "ODB++",
                                "formats": "ODB++",
                                "files": len(members),
                                "size_kb": max(1, out_zip.stat().st_size // 1024),
                                "source": f"samples/eval-kits/{rel_z}::{info.filename}",
                            })
                    except Exception:
                        continue
        except Exception:
            continue
    return odb_records


def write_package_index(records: list[dict], odb_records: list[dict]):
    lines = [
        "# Clean Drag-and-Drop Manufacturing Packages",
        "",
        "Generated by [scripts/repackage_samples.py](../scripts/repackage_samples.py) from the raw vendor archives in `reference/samples/eval-kits/`.",
        "Every `.zip` under `reference/samples/packages/` contains **only manufacturing files** (Gerber, Excellon drill/rout, IPC-D-356, `.gbrjob`, Pick-and-Place, and EDA companion parameter files — or standalone ODB++ trees) plus a `_package_info.json` identifier, and can be dragged directly into `gerber-toolkit`.",
        "",
        f"## 1. Gerber / Drill / IPC-D-356 Packages ({len(records)} boards)",
        "",
        "| Package ZIP (`reference/samples/packages/`) | Corpus ID | EDA Tool | Formats | Files | Size |",
        "| :--- | :--- | :--- | :--- | ---: | ---: |",
    ]
    for r in records:
        lines.append(
            f"| `{r['zip']}` | `{r['corpus_id']}` | {r['eda_tool']} | {r['formats']} | {r['files']} | {r['size_kb']:,} KB |"
        )

    lines.extend([
        "",
        f"## 2. Standalone ODB++ Packages ({len(odb_records)} packages)",
        "",
        "| Package ZIP (`reference/samples/packages/`) | Vendor | Source | Files | Size |",
        "| :--- | :--- | :--- | ---: | ---: |",
    ])
    for r in odb_records:
        lines.append(
            f"| `{r['zip']}` | {r['vendor']} | `{r['source']}` | {r['files']} | {r['size_kb']:,} KB |"
        )

    DOC_PATH.write_text("\n".join(lines) + "\n", encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description="Repackage raw vendor eval kits into clean drag-and-drop manufacturing zips.")
    parser.add_argument("--no-update-manifests", action="store_true")
    args = parser.parse_args()

    records = repackage_corpus_boards(update_manifests=not args.no_update_manifests)
    odb_records = extract_odb_packages()
    write_package_index(records, odb_records)

    total_kb = sum(r["size_kb"] for r in records) + sum(r["size_kb"] for r in odb_records)
    print(f"Created {len(records)} Gerber/Drill/IPC zips + {len(odb_records)} ODB++ zips in {OUT_DIR} ({total_kb/1024:.1f} MB total)")


if __name__ == "__main__":
    main()
