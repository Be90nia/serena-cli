#!/usr/bin/env python3
"""bench_coldstart.py — serena-cli daemon 冷启动分相基准（wave4 §C2 步骤 2）。

本切片只交付工具 + 小样实跑；全量基准归 D2（禁在本切片装 LS）。

分相口径（plan §C2 步骤 2；daemon 每轮独占，stop-all 起手）：
  P1 = list-dir <fixture> 首条命令（daemon lazy-spawn + HTTP + fs 工具，不拉 LS）
  P2 = wait-ready --stage symbol（LS spawn + initialize 握手 + 首符号非空）
  P3 = wait-ready --stage semantic（类型分析层 hover 非空）
  P4 = wait-ready --stage def（可选 --with-def，默认关）
每轮：t0 → list-dir(t1) → wait symbol(t2) → wait semantic(t3)；记录
P1=t1-t0 / P2=t2-t1 / P3=t3-t2 / total=t3-t0。wait-ready 必带
--wait-until-ready（GH#4：抑制探针 3 连超时早降级——慢 LS 否则被误判）。

退出语义：exit 0 = ok；exit 4 = DNF（超时记录非失败，记 dnf_stage）；
exit 1 + LS_NOT_INSTALLED = SKIP（记原因）；其它非 0 = ERROR（stderr 前
400 字符）。N 轮成功轮取中位数；max/min > 2 → UNSTABLE（不判达标，PM 决定
补轮次）。阈值常量在顶部——PM 拍板（计划 §5.2），改这里即可。
脚本自身退出码：报告落盘即 0（判定看报告，SKIP/DNF 均记录非失败）；
跑了轮次但无一成功 = 1；--selftest 断言失败 = 1。

env 纪律（constitution §5.2）：每轮 RUST_LOG=info +
SERENA_DAEMON_LOG=<root>/logs/<lang>-r<k>.log（D3 归因证据，运行后保留）；
SERENA_HANDSHAKE_TIMEOUT_SECS 不覆盖（剔除后记录默认值 30 供归因）。

CLI:
  python scripts/bench_coldstart.py --langs <comma|all> [--rounds 3]
      [--timeout 180] [--out local/bench-coldstart-<date>] [--make-fixtures]
      [--keep-fixtures] [--with-def] [--cli PATH] [--root DIR]
  python scripts/bench_coldstart.py --selftest   # rust 1 轮 + JSON schema 断言
  python scripts/bench_coldstart.py --dry-run    # 列全语言计划（不跑 daemon）

doctor 映射（§0.6-6）：内置 doctor-id → bench-lang 表，键 =
local/doctor-installed.json 的 id；清单里映射表不认识的 id 记入
unmapped_doctor_ids（缺映射记录）；语言的所有 doctor id 均未装 → SKIP。
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import statistics
import subprocess
import sys
import time
from datetime import date
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import bench_fixtures

REPO_ROOT = Path(__file__).resolve().parents[1]

# ---- 判定阈值（PM 拍板，计划 §5.2——改这里即可） ----
PASS_TOTAL_S = 30
PASS_TOTAL_S_HEAVY = 120
HEAVY_LANGS = {"java", "csharp", "metals"}
# ---- 运行参数默认 ----
DEFAULT_ROUNDS = 3
DEFAULT_TIMEOUT = 180
# constitution §5.2：基准不覆盖握手超时，剔除环境值并记录默认供归因
HANDSHAKE_TIMEOUT_DEFAULT_S = 30
SUBPROCESS_GRACE_S = 15  # CLI 自身 --timeout 之上的进程级宽限
STDERR_MAX = 400
VERDICTS = ("pass", "slow", "unstable", "dnf", "skip", "error")

# doctor-id → bench-lang（§0.6-6：键 = local/doctor-installed.json 的 id；
# 缺映射 = 记入 unmapped_doctor_ids）。同一 LS 服务多语言写多值。
DOCTOR_ID_TO_LANGS: dict[str, tuple[str, ...]] = {
    "rust-analyzer": ("rust",),
    "typescript-language-server": ("typescript", "javascript"),
    "pyright": ("python",),
    "gopls": ("go",),
    "jdtls": ("java",),
    "csharp-ls": ("csharp",),
    "clangd": ("c", "cpp"),
    "bash-language-server": ("bash",),
    "vscode-json-languageserver": ("json",),
    "powershell": ("powershell",),
    "vue-language-server": ("vue",),
    "svelteserver": ("svelte",),
    "astro-ls": ("astro",),
    "yaml-language-server": ("yaml",),
    "vscode-html-language-server": ("html",),
    "vscode-css-language-server": ("css",),
    "some-sass-language-server": ("sass",),
    "sql": ("sql",),
    "pgls": ("sql",),
    "sqls-mysql": ("sql",),
    "docker-langserver": ("docker",),
    "marksman": ("markdown",),
    "kotlin": ("kotlin",),
    "nextflow": ("nextflow",),
    "intelephense": ("php",),
    "lua": ("lua",),
    "toml": ("toml",),
    "terraform": ("terraform",),
    "cue": ("cue",),
    "ansible-language-server": ("ansible",),
    "regal": ("regal",),
    "deno": ("deno",),
    "zls": ("zls",),
    "gleam": ("gleam",),
    "dart": ("dart",),
    "metals": ("metals",),
    "lean": ("lean",),
    "haskell-language-server-wrapper": ("haskell",),
    "erlang_ls": ("erlang",),
    "crystalline": ("crystal",),
    "ocamllsp": ("ocaml",),
    "qmlls": ("qml",),
    "sourcekit-lsp": ("swift",),
}

# doctor 清单里的非 LS 检查项（runtime/infra）——映射表刻意不含，不计缺映射
RUNTIME_CHECK_IDS = frozenset({
    "node", "npm", "uv", "uvx", "dotnet", "gem", "java", "go", "cargo",
    "rustup", "python", "python3", "pwsh", "PATH", "lock", "cache",
    "github", "cargo_metadata",
})


def eprint(*args: object) -> None:
    print(*args, file=sys.stderr)


def resolve_cli(explicit: str | None) -> str:
    """--cli > SERENA_CLI > 仓内 release/debug 产物 > PATH（PATH 兜底防误装
    旧版：基准测的是本仓二进制，仓内产物优先）。"""
    if explicit:
        return explicit
    env = os.environ.get("SERENA_CLI")
    if env:
        return env
    for rel in (
        "target/release/serena-cli.exe",
        "target/debug/serena-cli.exe",
        "target/release/serena-cli",
        "target/debug/serena-cli",
    ):
        candidate = REPO_ROOT / rel
        if candidate.is_file():
            return str(candidate)
    return "serena-cli"


def load_doctor_status() -> dict[str, str]:
    path = REPO_ROOT / "local" / "doctor-installed.json"
    if not path.is_file():
        sys.exit(f"bench: missing {path}; regenerate via `serena-cli doctor --json > {path}`")
    checks = json.loads(path.read_text(encoding="utf-8"))["checks"]
    return {c["id"]: c.get("status", "?") for c in checks}


def check_mapping(doctor: dict[str, str]) -> tuple[list[str], list[str]]:
    """返回 (unmapped_doctor_ids, stale_mapping_ids)。§0.6-6 缺映射记录。"""
    unmapped = sorted(set(doctor) - set(DOCTOR_ID_TO_LANGS) - RUNTIME_CHECK_IDS)
    stale = sorted(set(DOCTOR_ID_TO_LANGS) - set(doctor))
    return unmapped, stale


def lang_doctor(lang: str, doctor: dict[str, str]) -> tuple[list[str], bool]:
    ids = sorted(i for i, langs in DOCTOR_ID_TO_LANGS.items() if lang in langs)
    if not ids:
        sys.exit(f"bench: internal error — no doctor id maps to bench lang {lang!r}")
    installed = any(doctor.get(i) == "ok" for i in ids)
    return ids, installed


def make_env(log_path: Path) -> dict[str, str]:
    env = dict(os.environ)
    env["RUST_LOG"] = "info"
    env["SERENA_DAEMON_LOG"] = str(log_path)
    # 基准基线：不覆盖握手/等待超时（显式 --timeout 已给，防环境串味）
    env.pop("SERENA_HANDSHAKE_TIMEOUT_SECS", None)
    env.pop("SERENA_WAIT_READY_TIMEOUT_SECS", None)
    return env


def run_cli(cmd: list[str], env: dict[str, str], timeout_s: float) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        cmd, env=env, capture_output=True, text=True,
        encoding="utf-8", errors="replace", timeout=timeout_s,
    )


def run_round(
    cli: str, fdir: Path, probe_abs: Path, timeout: int, k: int,
    logs_dir: Path, with_def: bool,
) -> dict[str, object]:
    """一轮分相测量。stop-all 在 t0 之前（不计时）。"""
    rec: dict[str, object] = {
        "round": k, "status": "ok", "p1": None, "p2": None, "p3": None,
        "p4": None, "total": None, "exit": None, "stage": None, "stderr": "",
    }
    env = make_env(logs_dir / f"{fdir.name}-r{k}.log")
    subprocess.run([cli, "stop-all"], env=env, capture_output=True, timeout=60)

    t0 = time.perf_counter()
    p1 = run_cli([cli, "list-dir", str(fdir), "--project", str(fdir)], env, timeout + SUBPROCESS_GRACE_S)
    rec["p1"] = round(time.perf_counter() - t0, 3)
    if p1.returncode != 0:
        rec.update(status="error", exit=p1.returncode, stderr=(p1.stderr or p1.stdout or "")[:STDERR_MAX])
        return rec

    stages = [("p2", "symbol"), ("p3", "semantic")]
    if with_def:
        stages.append(("p4", "def"))
    for key, stage in stages:
        t = time.perf_counter()
        cmd = [
            cli, "--project", str(fdir), "wait-ready", "--stage", stage,
            "--file", str(probe_abs), "--timeout", str(timeout), "--wait-until-ready",
        ]
        try:
            proc = run_cli(cmd, env, timeout + SUBPROCESS_GRACE_S)
        except subprocess.TimeoutExpired:
            rec.update(
                status="dnf", stage=stage, exit=4,
                total=round(time.perf_counter() - t0, 3),
                stderr=f"script-level timeout after {timeout + SUBPROCESS_GRACE_S}s",
            )
            return rec
        rec[key] = round(time.perf_counter() - t, 3)
        rec["exit"] = proc.returncode
        if proc.returncode == 0:
            continue
        combined = (proc.stderr or "") + (proc.stdout or "")
        rec["total"] = round(time.perf_counter() - t0, 3)
        if proc.returncode == 4:
            rec.update(status="dnf", stage=stage)
            return rec
        if proc.returncode == 1 and "LS_NOT_INSTALLED" in combined:
            rec.update(status="skip", stage=stage, stderr=combined.strip()[:STDERR_MAX])
            return rec
        rec.update(status="error", stage=stage, stderr=combined.strip()[:STDERR_MAX])
        return rec
    rec["total"] = round(time.perf_counter() - t0, 3)
    return rec


def median_of(recs: list[dict[str, object]], key: str) -> float | None:
    vals = [r[key] for r in recs if r.get(key) is not None]
    return round(statistics.median(vals), 3) if vals else None


def summarize(lang: str, recs: list[dict[str, object]], threshold: float,
              ids: list[str], probe: str, fdir: Path) -> dict[str, object]:
    ok = [r for r in recs if r["status"] == "ok"]
    median = {key: median_of(ok, key) for key in ("p1", "p2", "p3", "p4", "total")}
    verdict: str
    skip_reason: str | None = None
    if any(r["status"] == "skip" for r in recs):
        verdict = "skip"
        skip_reason = next((str(r["stderr"]) for r in recs if r["status"] == "skip"), "") or "LS_NOT_INSTALLED"
    elif any(r["status"] == "error" for r in recs):
        verdict = "error"
    elif any(r["status"] == "dnf" for r in recs):
        verdict = "dnf"
    else:
        totals = [float(r["total"]) for r in ok]
        if len(totals) >= 2 and max(totals) / min(totals) > 2:
            verdict = "unstable"  # 不判达标，PM 决定补轮次
        elif median["total"] is not None and median["total"] <= threshold:
            verdict = "pass"
        else:
            verdict = "slow"
    rec: dict[str, object] = {
        "lang": lang, "doctor_ids": ids, "probe": probe, "fixture": fdir.as_posix(),
        "threshold_s": threshold, "rounds": recs, "median": median, "verdict": verdict,
    }
    if skip_reason:
        rec["skip_reason"] = skip_reason
    return rec


def print_summary(records: list[dict[str, object]]) -> None:
    def fmt(v: object) -> str:
        return f"{v:.3f}" if isinstance(v, float) else "-"

    print(f"{'lang':<12} {'verdict':<9} {'medP1':>8} {'medP2':>8} {'medP3':>8} {'medTotal':>9}  note")
    for rec in records:
        med = rec["median"]
        note = str(rec.get("skip_reason", ""))[:60]
        if rec["verdict"] == "dnf":
            note = next((str(r.get("stage")) for r in rec["rounds"] if r["status"] == "dnf"), note)  # type: ignore[union-attr]
        print(
            f"{rec['lang']:<12} {rec['verdict']:<9} {fmt(med['p1']):>8} {fmt(med['p2']):>8} "
            f"{fmt(med['p3']):>8} {fmt(med['total']):>9}  {note}"
        )


def write_report(out: Path, meta: dict[str, object], records: list[dict[str, object]]) -> None:
    out.parent.mkdir(parents=True, exist_ok=True)
    report = {"meta": meta, "langs": records}
    json_path = out.with_suffix(".json")
    with open(json_path, "w", encoding="utf-8", newline="\n") as f:
        json.dump(report, f, ensure_ascii=False, indent=2)
        f.write("\n")

    def fmt(v: object) -> str:
        return f"{v:.3f}" if isinstance(v, float) else "-"

    lines = [
        "# serena-cli 冷启动基准",
        "",
        f"- 生成: {meta['generated']}  cli: `{meta['cli']}`",
        f"- rounds={meta['rounds']} timeout={meta['timeout_s']}s "
        f"阈值: 通用 {PASS_TOTAL_S}s / heavy {PASS_TOTAL_S_HEAVY}s {sorted(HEAVY_LANGS)}",
        f"- handshake 默认 {HANDSHAKE_TIMEOUT_DEFAULT_S}s（未覆盖）；doctor: `{meta['doctor_manifest']}`",
    ]
    unmapped = meta.get("unmapped_doctor_ids")
    if unmapped:
        lines.append(f"- unmapped doctor ids（§0.6-6 缺映射记录）: {', '.join(unmapped)}")  # type: ignore[arg-type]
    stale = meta.get("stale_mapping_ids")
    if stale:
        lines.append(f"- stale mapping ids（映射表有而 doctor 清单无）: {', '.join(stale)}")  # type: ignore[arg-type]
    lines += [
        "",
        "| 语言 | doctor | 轮次 | P1(s) | P2(s) | P3(s) | 总(s) | 判定 | 备注 |",
        "|---|---|---|---|---|---|---|---|---|",
    ]
    for rec in records:
        ids = ",".join(rec["doctor_ids"])  # type: ignore[arg-type]
        for r in rec["rounds"]:  # type: ignore[union-attr]
            note = str(r["stderr"])[:80] or str(r.get("stage") or "")
            lines.append(
                f"| {rec['lang']} | {ids} | r{r['round']} | {fmt(r['p1'])} | {fmt(r['p2'])} | "
                f"{fmt(r['p3'])} | {fmt(r['total'])} | {r['status']} | {note} |"
            )
        med = rec["median"]
        note2 = f"thr={rec['threshold_s']}s"
        if rec.get("skip_reason"):
            note2 += f" skip: {str(rec['skip_reason'])[:60]}"
        lines.append(
            f"| **{rec['lang']} median** | | | {fmt(med['p1'])} | {fmt(med['p2'])} | "
            f"{fmt(med['p3'])} | **{fmt(med['total'])}** | **{rec['verdict']}** | {note2} |"
        )
    md_path = out.with_suffix(".md")
    with open(md_path, "w", encoding="utf-8", newline="\n") as f:
        f.write("\n".join(lines) + "\n")
    eprint(f"[bench] report: {json_path.as_posix()} / {md_path.as_posix()}")


def assert_schema(rec: dict[str, object]) -> None:
    """--selftest 的 JSON schema 断言（plan §C2 VERIFY-A）。"""
    need = {"lang", "rounds", "median", "verdict", "threshold_s", "doctor_ids", "probe"}
    miss = need - set(rec)
    if miss:
        raise ValueError(f"schema: record missing keys {sorted(miss)}")
    if rec["verdict"] not in VERDICTS:
        raise ValueError(f"schema: bad verdict {rec['verdict']!r}")
    if not rec["rounds"]:
        raise ValueError("schema: no rounds recorded")
    need_round = {"round", "status", "p1", "p2", "p3", "total", "exit", "stage", "stderr"}
    for r in rec["rounds"]:  # type: ignore[union-attr]
        miss = need_round - set(r)  # type: ignore[arg-type]
        if miss:
            raise ValueError(f"schema: round missing keys {sorted(miss)}")
    med = rec["median"]
    assert isinstance(med, dict)
    for key in ("p1", "p2", "p3", "total"):
        if key not in med:
            raise ValueError(f"schema: median missing {key}")


def print_dry_run(langs: list[str], cli: str, doctor: dict[str, str],
                  unmapped: list[str], stale: list[str], root: Path) -> None:
    print(f"cli: {cli}")
    print(f"fixture root: {root.as_posix()}  (fixture 不入仓，cargo 工程禁入 workspace)")
    print(f"thresholds: 通用 {PASS_TOTAL_S}s / heavy {PASS_TOTAL_S_HEAVY}s {sorted(HEAVY_LANGS)}")
    if unmapped:
        print(f"unmapped doctor ids（§0.6-6 缺映射记录）: {', '.join(unmapped)}")
    if stale:
        print(f"stale mapping ids（映射表有而 doctor 清单无）: {', '.join(stale)}")
    print()
    print(f"{'lang':<12} {'doctor id':<34} {'status':<6} {'probe':<28} files  threshold")
    for lang in langs:
        ids, installed = lang_doctor(lang, doctor)
        status = "ok" if installed else "MISS"
        spec = bench_fixtures.FIXTURES[lang]
        thr = PASS_TOTAL_S_HEAVY if lang in HEAVY_LANGS else PASS_TOTAL_S
        print(f"{lang:<12} {','.join(ids):<34} {status:<6} {spec['probe']:<28} {len(spec['files']):>3}    {thr}s")


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(
        description="serena-cli daemon 冷启动分相基准（C2 工具交付；全量归 D2）",
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    ap.add_argument("--langs", default="all", help="逗号分隔语言，或 all")
    ap.add_argument("--rounds", type=int, default=DEFAULT_ROUNDS)
    ap.add_argument("--timeout", type=int, default=DEFAULT_TIMEOUT, help="wait-ready 单档超时（秒）")
    ap.add_argument("--out", default=None, help="报告前缀（默认 local/bench-coldstart-<YYYYMMDD>）")
    ap.add_argument("--make-fixtures", action="store_true", help="跑前（幂等）生成 fixture")
    ap.add_argument("--keep-fixtures", action="store_true", help="跑后不删 fixture（默认删，logs 保留）")
    ap.add_argument("--with-def", action="store_true", help="追加 P4 = wait-ready --stage def")
    ap.add_argument("--selftest", action="store_true", help="rust 1 轮 + JSON schema 断言，stdout 末行 selftest: OK")
    ap.add_argument("--dry-run", action="store_true", help="只列全语言计划（不跑 daemon）")
    ap.add_argument("--cli", default=None, help="serena-cli 路径（默认仓内 release 产物）")
    ap.add_argument("--root", default=None, help="fixture 根目录覆盖（默认 %%TEMP%%/serena-bench）")
    a = ap.parse_args(argv)

    if a.selftest:
        langs, rounds = ["rust"], 1
        a.make_fixtures = True
    else:
        rounds = a.rounds
        langs = bench_fixtures.parse_langs(a.langs)

    root = Path(a.root) if a.root else bench_fixtures.default_root()
    logs_dir = root / "logs"
    logs_dir.mkdir(parents=True, exist_ok=True)
    cli = resolve_cli(a.cli)
    doctor = load_doctor_status()
    unmapped, stale = check_mapping(doctor)

    if a.dry_run:
        print_dry_run(langs, cli, doctor, unmapped, stale, root)
        return 0

    if a.make_fixtures:
        bench_fixtures.write_fixtures(langs, root)

    meta: dict[str, object] = {
        "generated": date.today().isoformat(),
        "cli": cli,
        "rounds": rounds,
        "timeout_s": a.timeout,
        "handshake_timeout_default_s": HANDSHAKE_TIMEOUT_DEFAULT_S,
        "pass_total_s": PASS_TOTAL_S,
        "pass_total_s_heavy": PASS_TOTAL_S_HEAVY,
        "heavy_langs": sorted(HEAVY_LANGS),
        "doctor_manifest": (REPO_ROOT / "local" / "doctor-installed.json").as_posix(),
        "unmapped_doctor_ids": unmapped,
        "stale_mapping_ids": stale,
    }

    records: list[dict[str, object]] = []
    any_ok = False
    rounds_run = 0
    for lang in langs:
        spec = bench_fixtures.FIXTURES[lang]
        fdir = root / lang
        ids, installed = lang_doctor(lang, doctor)
        threshold = PASS_TOTAL_S_HEAVY if lang in HEAVY_LANGS else PASS_TOTAL_S
        if not installed:
            statuses = ",".join(f"{i}={doctor.get(i, 'absent')}" for i in ids)
            records.append({
                "lang": lang, "doctor_ids": ids, "probe": spec["probe"],
                "fixture": fdir.as_posix(), "threshold_s": threshold,
                "rounds": [], "median": {"p1": None, "p2": None, "p3": None, "p4": None, "total": None},
                "verdict": "skip",
                "skip_reason": f"doctor: none installed ({statuses})",
            })
            eprint(f"[bench] {lang}: SKIP — doctor 未装")
            continue
        probe_abs = fdir / spec["probe"]
        if not probe_abs.is_file():
            sys.exit(f"bench: probe missing: {probe_abs.as_posix()} (pass --make-fixtures — fixture 不入仓)")
        recs = []
        for k in range(1, rounds + 1):
            rounds_run += 1
            r = run_round(cli, fdir, probe_abs, a.timeout, k, logs_dir, a.with_def)
            recs.append(r)
            eprint(
                f"[bench] {lang} r{k}: {r['status']} p1={r['p1']} p2={r['p2']} p3={r['p3']} "
                f"total={r['total']} {str(r['stderr'])[:100]}"
            )
            if r["status"] == "ok":
                any_ok = True
            if r["status"] in ("skip", "error"):
                break  # SKIP 确定性 / ERROR 不值得同轮重试（重跑整脚本定性）
        records.append(summarize(lang, recs, threshold, ids, spec["probe"], fdir))

    # 收尾恢复原状：daemon 清理；fixture 用后即删（--keep-fixtures 保留；logs 留作 D3 归因）
    subprocess.run([cli, "stop-all"], capture_output=True, timeout=60)
    if not a.keep_fixtures:
        for lang in langs:
            fdir = root / lang
            shutil.rmtree(fdir, ignore_errors=True)
            if fdir.exists():  # Windows：垂死 LS 子进程占目录 → 文件已删、目录壳残留
                time.sleep(2.0)
                shutil.rmtree(fdir, ignore_errors=True)
                if fdir.exists():
                    eprint(f"[bench] warn: fixture cleanup incomplete (LS child still holds dir): {fdir.as_posix()}")

    out = Path(a.out) if a.out else REPO_ROOT / "local" / f"bench-coldstart-{date.today().strftime('%Y%m%d')}"
    write_report(out, meta, records)
    print_summary(records)

    if a.selftest:
        rec = records[0]
        assert_schema(rec)
        if rec["verdict"] in ("error", "skip", "dnf"):
            eprint(f"selftest: FAILED — rust {rec['verdict']}: {rec['rounds'][0]['stderr'][:200]}")  # type: ignore[index]
            return 1
        print("selftest: OK")
        return 0
    # SKIP 是「记录非失败」：全 SKIP（未跑任何轮次）= 合法测量结果 exit 0；
    # 跑了轮次但无一成功 = 环境性失败 exit 1
    return 0 if (any_ok or rounds_run == 0) else 1


if __name__ == "__main__":
    sys.exit(main())
