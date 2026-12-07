#!/usr/bin/env python3
"""C1 / E12 conformance-scope audit probe (QA, read-only).

Answers "what does *full* W3C OWL 2 conformance-suite coverage require beyond
the 532 accepted rows?" by running — with the *harness' own* verdict logic —
every manifest case that ``scripts/w3c/run_w3c.py`` excludes, and by
accounting for every one of the 489 manifest TestCases exactly once.

Buckets (mutually exclusive, harness precedence order):
  accepted               DL species + Approved + semantic type  -> run by run_w3c.sh
                         (evidence comes from a real harness run, not from this probe)
  dl_not_approved        DL species, status != Approved         -> W3C: not part of the
                         approved suite (Proposed / no status); Extracredit = optional
  full_approved          FULL-only species, Approved, semantic  -> OWL 2 FULL documents,
                         outside an OWL 2 DL conformance claim
  full_not_approved      FULL-only species, status != Approved  -> doubly out of scope
  no_semantic_type       no expected verdict (profile-identification only) -> not runnable

This probe executes the second/third/fourth buckets through
``run_w3c.run_case`` (payload selection, import rewriting, CLI verdict rules —
all untouched, imported, not copied) so the verdicts are exactly what the
acceptance harness would report.  Read-only: never modifies the corpus, the
harness, or production code; results go to ``target/`` only.

Usage:
  python3 tests/w3c_scope_audit.py [--engine both] [--timeout 10] [--jobs N]
"""

from __future__ import annotations

import argparse
import json
import sys
import tempfile
import time
import uuid
import xml.etree.ElementTree as ET
from collections import Counter
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(REPO_ROOT / "scripts" / "w3c"))
import run_w3c as w  # noqa: E402

OUT_JSON = REPO_ROOT / "target" / "w3c-scope-audit.json"


def load_all_cases() -> list[dict]:
    """Parse the manifest exactly like ``run_w3c.load_cases`` but keep *every*
    case, tagged with its bucket instead of being dropped."""
    raw = w.MANIFEST.read_text(encoding="utf-8")
    try:
        root = ET.fromstring(w.preprocess(raw))
    except ET.ParseError as exc:
        raise SystemExit(f"manifest XML parse failed: {exc}") from exc

    cases: list[dict] = []
    for el in root.iter(f"{{{w.TEST_NS}}}TestCase"):
        subject = el.get(f"{{{w.RDF_NS}}}about") or el.get(f"{{{w.RDF_NS}}}nodeID") or "?"
        types: set[str] = set()
        statuses: set[str] = set()
        species: set[str] = set()
        profiles: set[str] = set()
        identifier = None
        payloads: dict[str, str] = {}
        for child in el:
            name = w.local_name(child.tag)
            ns = child.tag[1:].split("}", 1)[0] if child.tag.startswith("{") else ""
            if ns == w.RDF_NS and name == "type":
                loc = w.resource_local(child)
                if loc:
                    types.add(loc)
            elif ns == w.TEST_NS:
                if name == "identifier":
                    identifier = (child.text or "").strip()
                elif name == "status":
                    loc = w.resource_local(child)
                    if loc:
                        statuses.add(loc)
                elif name == "species":
                    loc = w.resource_local(child)
                    if loc:
                        species.add(loc)
                elif name == "profile":
                    loc = w.resource_local(child)
                    if loc:
                        profiles.add(loc)
                elif name in w.PAYLOAD_ROLES:
                    payloads[name] = child.text or ""
        case = {
            "subject": subject,
            "identifier": identifier or subject.rsplit("/", 1)[-1],
            "types": types,
            "statuses": statuses,
            "species": species,
            "profiles": profiles,
            "payloads": payloads,
        }
        semantic = [t for t in w.TYPE_PRECEDENCE if t in types]
        dl = "DL" in species
        approved = "Approved" in statuses
        if dl and approved and semantic:
            case["bucket"] = "accepted"
        elif dl and not approved and semantic:
            case["bucket"] = "dl_not_approved"
        elif not dl and approved and semantic:
            case["bucket"] = "full_approved"
        elif not dl and not approved and semantic:
            case["bucket"] = "full_not_approved"
        else:
            case["bucket"] = "no_semantic_type"
        if semantic:
            case["test_type"] = semantic[0]
        cases.append(case)
    return cases


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--engine", choices=("traditional", "hyper", "both"), default="both")
    ap.add_argument("--timeout", type=float, default=10.0)
    ap.add_argument("--jobs", type=int, default=8)
    args = ap.parse_args(argv)

    w.guard_corpus()
    import_map = w.load_import_map()
    oxidowl = w.DEFAULT_OXIDOWL
    if not oxidowl.is_file():
        print(f"error: {oxidowl} missing (run: cargo build --release)", file=sys.stderr)
        return 3

    cases = load_all_cases()
    buckets = Counter(c["bucket"] for c in cases)
    print("== manifest partition (all 489 cases, one bucket each) ==", file=sys.stderr)
    for name in ("accepted", "dl_not_approved", "full_approved",
                 "full_not_approved", "no_semantic_type"):
        print(f"  {name:20} {buckets[name]:>4}", file=sys.stderr)

    runnable = [c for c in cases if c["bucket"] in
                 ("dl_not_approved", "full_approved", "full_not_approved")]
    engines = ("traditional", "hyper") if args.engine == "both" else (args.engine,)
    tasks = [(c, e) for c in runnable for e in engines]
    print(f"probing {len(runnable)} excluded cases x {len(engines)} engine(s) "
          f"= {len(tasks)} runs", file=sys.stderr)

    rows: list[dict] = []
    started = time.monotonic()
    with tempfile.TemporaryDirectory(prefix="w3c-audit-") as tmpdir:
        ctx = {"tmpdir": tmpdir, "oxidowl": oxidowl, "timeout_s": args.timeout,
               "import_map": import_map}

        def work(task):
            case, eng = task
            return w.run_case(case, ctx, eng, uuid.uuid4().hex[:16])

        done = 0
        with ThreadPoolExecutor(max_workers=max(1, args.jobs)) as pool:
            futures = {pool.submit(work, t): t for t in tasks}
            for fut in as_completed(futures):
                case, eng = futures[fut]
                try:
                    row = fut.result()
                except Exception as exc:  # noqa: BLE001 - one case must not abort the audit
                    row = {"identifier": case["identifier"], "engine": eng,
                           "test_type": case.get("test_type", "?"),
                           "bucket": case["bucket"], "verdict": "ERROR",
                           "reason": f"probe exception: {type(exc).__name__}: {exc}"[:300],
                           "elapsed_ms": 0}
                row["bucket"] = case["bucket"]
                row["status"] = ",".join(sorted(case["statuses"])) or "<no status>"
                rows.append(row)
                done += 1
                if done % 25 == 0 or row["verdict"] != "PASS":
                    print(f"[{done}/{len(tasks)}] {eng} {case['bucket']} "
                          f"{case['identifier']} -> {row['verdict']}", file=sys.stderr)

    rows.sort(key=lambda r: (r["bucket"], r.get("test_type", ""), r["identifier"],
                             r["engine"]))
    result = {
        "schema": "oxidowl.w3c-scope-audit.v1",
        "generated_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "manifest_sha256": w.guard_corpus()["sha256"],
        "partition": dict(buckets),
        "wall_seconds": round(time.monotonic() - started, 3),
        "rows": rows,
    }
    OUT_JSON.parent.mkdir(parents=True, exist_ok=True)
    OUT_JSON.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")

    print("\n== excluded-bucket verdicts (probe) ==")
    by_bucket: dict[str, Counter] = {}
    for row in rows:
        by_bucket.setdefault(f"{row['bucket']}|{row['engine']}", Counter())[row["verdict"]] += 1
    for key in sorted(by_bucket):
        c = by_bucket[key]
        print(f"  {key:42} {dict(c)}")
    nonpass = [r for r in rows if r["verdict"] != "PASS"]
    print(f"\n  probe rows: {len(rows)}  non-PASS: {len(nonpass)}")
    for r in nonpass[:40]:
        print(f"    {r['bucket']:20} {r['engine']:12} {r['identifier']:45} "
              f"{r['verdict']:12} {r.get('reason', '')[:90]}")
    if len(nonpass) > 40:
        print(f"    … {len(nonpass) - 40} more in {OUT_JSON}")
    print(f"\nwrote {OUT_JSON}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
