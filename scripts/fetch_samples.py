#!/usr/bin/env python3
"""
Reproducible PCB manufacturing sample downloader & inventory tool.

Reads board tables from docs/SAMPLE_SOURCES.md, downloads direct .zip / /lit/zip/
packages (and optionally discovers .zip links on TI/ADI product pages), saves them
under reference/samples/eval-kits/, inspects both top-level and nested archives
for Gerber / Excellon / ODB++ / IPC-2581 / IPC-D-356 / CAD files, and updates
docs/SAMPLE_SOURCES.md with exact download links, filenames, sizes, and contents.

Usage:
    python scripts/fetch_samples.py --vendor all
    python scripts/fetch_samples.py --vendor ti --discover
    python scripts/fetch_samples.py --vendor adi --discover
"""

import argparse
import io
import os
import re
import sys
import tarfile
import time
import zipfile
from pathlib import Path

try:
    from curl_cffi import requests
except ImportError:
    sys.exit("Missing dependency: curl_cffi. Install with: pip install curl_cffi")

REPO = Path(__file__).resolve().parent.parent
MD_PATH = REPO / "docs" / "SAMPLE_SOURCES.md"

GERBER_EXTS = {
    ".gbr", ".art", ".gtl", ".gbl", ".gto", ".gbo", ".gts", ".gbs", ".gtp", ".gbp",
    ".gko", ".gm1", ".gm2", ".g1", ".g2", ".g3", ".g4", ".gl2", ".gl3", ".pho", ".gbx",
    ".top", ".bot", ".smt", ".smb", ".sst", ".ssb", ".spt", ".spb", ".oln", ".fab",
}
DRILL_EXTS = {".drl", ".xln", ".exc", ".rou", ".ncd", ".tap", ".xnc"}
IPC356_EXTS = {".ipc", ".356", ".ipc356"}
CAD_EXTS = {".pcbdoc", ".schdoc", ".brd", ".dsn", ".kicad_pcb", ".kicad_sch", ".alg", ".mcm"}


def load_cookies(path: Path):
    """Load Netscape cookies.txt (including #HttpOnly_ lines) without logging secrets."""
    cookies = []
    if not path or not path.exists():
        return cookies
    for raw in path.read_text(encoding="utf-8", errors="ignore").splitlines():
        line = raw.strip()
        if not line:
            continue
        if line.startswith("#HttpOnly_"):
            line = line[len("#HttpOnly_"):]
        elif line.startswith("#"):
            continue
        parts = line.split("\t")
        if len(parts) >= 7:
            domain, _flag, cpath, _secure, _expires, name, value = parts[:7]
            cookies.append((domain, cpath, name, value))
    return cookies


def make_session(cookie_path: Path):
    sess = requests.Session(impersonate="chrome")
    for domain, cpath, name, value in load_cookies(cookie_path):
        sess.cookies.set(name, value, domain=domain.lstrip("."), path=cpath)
    return sess


def summarize_zip(path: Path) -> str:
    counts = {
        "gerber": 0, "drill": 0, "odb++": 0, "ipc356": 0,
        "ipc2581": 0, "cad": 0, "pdf": 0, "other": 0,
    }
    nested_zips = 0

    def scan_names(names, zf=None):
        nonlocal nested_zips
        for n in names:
            if n.endswith("/"):
                continue
            low = n.lower()
            base = os.path.basename(low)
            ext = os.path.splitext(base)[1]
            if base == "matrix" and ("/matrix/" in low or low.endswith("/matrix")):
                counts["odb++"] += 1
            elif ext in GERBER_EXTS:
                counts["gerber"] += 1
            elif ext in DRILL_EXTS or ("drill" in base and ext == ".txt"):
                counts["drill"] += 1
            elif ext in IPC356_EXTS or ("ipc" in base and "356" in base):
                counts["ipc356"] += 1
            elif ext in {".cvg"} or ("2581" in base and ext == ".xml"):
                counts["ipc2581"] += 1
            elif ext in CAD_EXTS:
                counts["cad"] += 1
            elif ext == ".pdf":
                counts["pdf"] += 1
            elif ext == ".zip" and zf is not None:
                nested_zips += 1
                try:
                    data = zf.read(n)
                    with zipfile.ZipFile(io.BytesIO(data)) as nzf:
                        scan_names(nzf.namelist(), None)
                except Exception:
                    pass
            elif ext in {".tgz", ".tar.gz"} and zf is not None:
                try:
                    data = zf.read(n)
                    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as tf:
                        tnames = tf.getnames()
                        if any(
                            x.lower().endswith("/matrix/matrix") or x.lower() == "matrix/matrix"
                            for x in tnames
                        ):
                            counts["odb++"] += 1
                        else:
                            scan_names(tnames, None)
                except Exception:
                    pass
            else:
                counts["other"] += 1

    try:
        with zipfile.ZipFile(path, "r") as zf:
            scan_names(zf.namelist(), zf)
    except Exception as e:
        return f"invalid zip ({e})"

    parts = [f"{k}:{counts[k]}" for k in ["gerber", "drill", "odb++", "ipc2581", "ipc356", "cad", "pdf"] if counts[k]]
    if nested_zips:
        parts.append(f"nested_zips:{nested_zips}")
    mfg_total = counts["gerber"] + counts["drill"] + counts["odb++"] + counts["ipc2581"] + counts["ipc356"]
    return (", ".join(parts) if parts else f"other:{counts['other']}"), mfg_total


def try_download(sess, url: str, out_path: Path):
    """Download a single URL (with ADI case/path fallbacks). Returns (ok, msg, contents, final_url)."""
    candidates = [url]
    if "-designsupport.zip" in url:
        candidates.append(url.replace("-designsupport.zip", "-DesignSupport.zip"))
    if "/evaluation-documentation/evaluation-design-files/" in url:
        candidates.append(
            url.replace(
                "/evaluation-documentation/evaluation-design-files/",
                "/reference-design-documentation/design-integration-files/",
            )
        )
    elif "/reference-design-documentation/design-integration-files/" in url and "/DC" in url:
        candidates.append(
            url.replace(
                "/reference-design-documentation/design-integration-files/",
                "/evaluation-documentation/evaluation-design-files/",
            )
        )

    last_msg = "failed"
    for cand in candidates:
        try:
            r = sess.get(cand, timeout=25, allow_redirects=True)
            ct = r.headers.get("content-type", "")
            if r.status_code != 200:
                last_msg = f"HTTP {r.status_code}"
                continue
            data = r.content
            if len(data) >= 4 and data[:4] == b"PK\x03\x04":
                out_path.write_bytes(data)
                summary, mfg_total = summarize_zip(out_path)
                if mfg_total == 0:
                    out_path.unlink(missing_ok=True)
                    return False, f"waived (no mfg files: {summary})", summary, cand
                return True, f"OK ({len(data)//1024} KB)", summary, cand
            snippet = data[:600].decode("utf-8", errors="ignore").lower()
            if "login.ti.com" in str(r.url) or "login.ti.com" in snippet or "myanalog" in snippet:
                last_msg = "login required"
                break
            if "verify you are a human" in snippet or "captcha" in snippet or "access denied" in snippet:
                last_msg = "bot-check/blocked"
                break
            last_msg = f"not a zip ({ct.split(';')[0]}, {len(data)} B)"
        except Exception as e:
            last_msg = f"error: {type(e).__name__}"
    return False, last_msg, None, url


SKIP_PATTERNS = (
    "ccs_", "code_composer", "_sdk_", "uniflash", "sysconfig", "c2000ware",
    "msp430ware", "installer", "linux.zip", "macos.zip", "osx.zip", "win64.zip",
    "firmware", "driver", "gui_composer", "setup", "runtime",
    "evaluation_software", "evaluation-software", "ltsketchbook", "s-parameters", "_api", "-api-",
)

def discover_zip_links(sess, page_url: str, vendor: str):
    """Fetch a TI or ADI product page and extract candidate hardware design-file .zip URLs."""
    try:
        r = sess.get(page_url, timeout=25, allow_redirects=True)
        if r.status_code != 200:
            return [], f"page HTTP {r.status_code}"
        html = r.text
    except Exception as e:
        return [], f"page error: {type(e).__name__}"

    found = []
    if vendor == "ti":
        # Prefer /lit/zip/XXXX (hardware design packages); skip software/IDE installers
        for m in re.findall(r'https?://www\.ti\.com/lit/zip/[A-Za-z0-9_-]+', html, flags=re.I):
            found.append(m)
        for m in re.findall(r'["\'](/lit/zip/[A-Za-z0-9_-]+)["\']', html, flags=re.I):
            found.append("https://www.ti.com" + m)
    elif vendor == "adi":
        for m in re.findall(r'https?://www\.analog\.com/media/en/[^"\'\s<>]+\.zip', html, flags=re.I):
            found.append(m)
        for m in re.findall(r'["\'](/media/en/[^"\'\s<>]+\.zip)["\']', html, flags=re.I):
            found.append("https://www.analog.com" + m)
        for m in re.findall(r'https?://wiki\.analog\.com/_media/[^"\'\s<>]+\.zip', html, flags=re.I):
            found.append(m)

    seen = set()
    unique = []
    for u in found:
        key = u.lower()
        if any(p in key for p in SKIP_PATTERNS):
            continue
        if key not in seen:
            seen.add(key)
            unique.append(u)
    return unique[:4], "ok"


def main():
    parser = argparse.ArgumentParser(description="Download and inventory PCB test-harness packages.")
    parser.add_argument("--vendor", choices=["all", "ti", "adi"], default="all")
    parser.add_argument("--discover", action="store_true", help="Discover .zip links on product pages for rows without working direct links")
    parser.add_argument("--cookies-ti", type=Path, default=REPO / "reference" / "samples" / "cookies_ti.txt")
    parser.add_argument("--cookies-adi", type=Path, default=REPO / "reference" / "samples" / "cookies_adi.txt")
    parser.add_argument("--out", type=Path, default=REPO / "reference" / "samples" / "eval-kits")
    parser.add_argument("--no-update-md", action="store_true", help="Do not modify docs/SAMPLE_SOURCES.md")
    args = parser.parse_args()

    out_ti = args.out / "ti"
    out_adi = args.out / "adi"
    out_ti.mkdir(parents=True, exist_ok=True)
    out_adi.mkdir(parents=True, exist_ok=True)

    ti_sess = make_session(args.cookies_ti)
    adi_sess = make_session(args.cookies_adi)

    lines = MD_PATH.read_text(encoding="utf-8").splitlines()
    section = 0
    new_lines = []
    downloaded = 0
    failed = 0
    discovered_count = 0

    for line in lines:
        if line.startswith("## 4. Texas Instruments"):
            section = 4
        elif line.startswith("## 5. Analog Devices"):
            section = 5
        elif line.startswith("## "):
            section = 0

        target_vendor = None
        if section == 4 and args.vendor in ("all", "ti"):
            target_vendor = "ti"
        elif section == 5 and args.vendor in ("all", "adi"):
            target_vendor = "adi"

        if target_vendor and line.startswith("| **"):
            cols = [c.strip() for c in line.strip("|").split("|")]
            if len(cols) >= 6:
                board = cols[0].strip("*")
                page_col = cols[2]
                dl_col = cols[3]
                status_col = cols[4]

                # Skip rows already successfully downloaded unless they have no status
                already_ok = "`downloaded`" in status_col
                if already_ok:
                    new_lines.append(line)
                    continue

                sess = ti_sess if target_vendor == "ti" else adi_sess
                out_dir = out_ti if target_vendor == "ti" else out_adi

                urls = re.findall(r"\((https?://[^)]+)\)", dl_col)
                direct_urls = [u for u in urls if u.lower().endswith(".zip") or "/lit/zip/" in u.lower()]

                # If --discover is set and we either have no direct URLs or previous attempt failed, scrape product page
                if args.discover and (not direct_urls or "`failed`" in status_col):
                    page_urls = re.findall(r"\((https?://[^)]+)\)", page_col)
                    if page_urls:
                        disc_urls, disc_msg = discover_zip_links(sess, page_urls[0], target_vendor)
                        time.sleep(0.8)
                        if disc_urls:
                            direct_urls = disc_urls
                            discovered_count += len(disc_urls)
                            # Update download column with discovered links
                            link_md = ", ".join(
                                f"[{u.rstrip('/').split('/')[-1]}]({u})" for u in disc_urls
                            )
                            cols[3] = link_md
                        elif not direct_urls:
                            print(f"[{board}] discover: no zip links ({disc_msg})", flush=True)
                            cols[4] = f"`pending` (no static zip on page: {disc_msg})"
                            cols[5] = "—"
                            line = "| " + " | ".join(cols) + " |"
                            new_lines.append(line)
                            continue

                if direct_urls:
                    statuses = []
                    contents_list = []
                    working_links = []
                    for u in direct_urls:
                        base = u.rstrip("/").split("/")[-1]
                        if not base.lower().endswith(".zip"):
                            base = f"{board}_{base}.zip"
                        base = re.sub(r"[^A-Za-z0-9._-]", "_", base)
                        out_path = out_dir / base
                        if out_path.exists() and out_path.stat().st_size > 100:
                            summary, _mfg = summarize_zip(out_path)
                            ok, msg, contents, final_u = (
                                True, f"cached ({out_path.stat().st_size//1024} KB)", summary, u
                            )
                        else:
                            ok, msg, contents, final_u = try_download(sess, u, out_path)
                            time.sleep(0.8)
                        print(f"[{board}] {base}: {msg}" + (f" -> {contents}" if contents else ""), flush=True)
                        if ok:
                            downloaded += 1
                            statuses.append(f"`downloaded` (`{target_vendor}/{base}`, {msg})")
                            working_links.append(f"[{final_u.rstrip('/').split('/')[-1]}]({final_u})")
                            if contents:
                                contents_list.append(contents)
                        else:
                            failed += 1
                            statuses.append(f"`failed` ({msg})")
                    if working_links:
                        cols[3] = ", ".join(working_links)
                    cols[4] = "; ".join(statuses)
                    cols[5] = "; ".join(contents_list) if contents_list else "—"
                    line = "| " + " | ".join(cols) + " |"

        new_lines.append(line)

    if not args.no_update_md:
        MD_PATH.write_text("\n".join(new_lines) + "\n", encoding="utf-8")
    print(f"\nDONE: {downloaded} downloaded, {failed} failed, {discovered_count} links discovered.")


if __name__ == "__main__":
    main()
