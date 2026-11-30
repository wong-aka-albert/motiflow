#!/usr/bin/env python3
"""收集 Motiflow 默认构建依赖闭包的许可文本，产出便携包要随附的许可目录与清单。

为什么要这个脚本
----------------
便携包会把一堆 Rust crates 编译进 `motiflow.exe`。二进制分发时，这些 crates 的
许可（绝大多数是 MIT / Apache-2.0）要求「随分发保留版权声明与许可全文」。
手写一份清单做不到、也不可复现，所以这里直接从 **真实的依赖闭包** 生成：

    cargo tree -p motiflow-app --edges normal --prefix none --format "{p}|{l}|{r}"

`--edges normal` 只保留运行时（含 proc-macro 展开后的）正常依赖，与
`cargo build -p motiflow-app`（默认 features）链接进 exe 的集合一致。

产出（相对于 --out 指定的 LICENSES 目录）：

    RUST-THIRD-PARTY.txt        逐包清单：name / version / SPDX / 上游仓库 / 许可文本位置
    RUST/<name>-<version>/...   从 cargo registry 源码目录原样复制来的 LICENSE/COPYING/NOTICE
    RUST/summary.json           给 PowerShell 打包脚本读的统计（ASCII，便于 PS 5.1 解析）

硬性检查（失败就不产包）
------------------------
* `cargo tree` / `cargo metadata` 出错 → 非零退出；
* 默认闭包里出现只能按 LGPL / GPL / AGPL 分发的 crate → 非零退出
  （双许可如 `Apache-2.0 OR GPL-2.0-only` 只要宽松分支可选就通过）；
* 闭包里出现 LAME 绑定（`mp3lame-*`）→ 非零退出。Motiflow 的 MP3 导出用的是
  纯 Rust 的 `rusty_mp3`（Apache-2.0），LAME 是 LGPL，不该再被链进便携包；
* 闭包里有内嵌字体 crate（许可表达式含 OFL-1.1 / Ubuntu-font-1.0）却找不到
  OFL/UFL 文本 → 非零退出（字体文件不必打包，但字体许可必须随包）。

用法（Python 3.8+，只要有 cargo 在 PATH 上）
----
    python scripts/collect-rust-licenses.py --out dist/motiflow-x/LICENSES

`--out` 目录不存在会自动创建；已存在的 `RUST/` 会先删掉，保证结果可复现。
"""

from __future__ import annotations

import argparse
import json
import re
import shutil
import subprocess
import sys
from pathlib import Path

# 许可文本的文件名特征。只认「名副其实」的文件，避免把 README、CHANGELOG 也抄进来。
#   LICENSE / LICENCE / COPYING / NOTICE / COPYRIGHT / UNLICENSE / OFL / UFL / PATENT(S)
LICENSE_NAME_RE = re.compile(
    r"(^|[-_.])(LICEN[CS]E|COPYING|NOTICE|COPYRIGHT|UNLICENSE|OFL|UFL|PATENTS?)([-_.0-9]|$)",
    re.IGNORECASE,
)
# 内嵌字体的许可经常放在 fonts/OFL.txt 这种子目录里，所以允许往下走两层；
# 但别往 src/tests 这种大目录里钻（有些 crate 的源码树很大）。
SKIP_DIR_NAMES = {
    "src",
    "tests",
    "benches",
    "examples",
    "target",
    ".git",
    ".github",
    "node_modules",
    "test",
    "test-data",
}
MAX_LICENSE_BYTES = 512 * 1024  # 许可文本都很小；超过这个尺寸的多半是别的东西
FONT_LICENSE_NAMES = ("OFL", "UFL", "UBUNTU-FONT-LICEN")

EXIT_CARGO_TREE = 2
EXIT_CARGO_METADATA = 3
EXIT_PARSE = 4
EXIT_COPYLEFT = 5
EXIT_MP3LAME = 6
EXIT_IO = 7
EXIT_FONT_LICENSE = 8
EXIT_LICENSE_TEXT = 9

# 少数 crate 的 crates.io 发布包漏掉了仓库里的 LICENSE 文件。这里从固定上游
# tag/commit 取回许可原文，随源码仓库保存，打包时复制进包；不依赖发布时的网络。
# 目录内容与来源见 scripts/license-overrides/README.md。
LICENSE_OVERRIDES = {
    "accesskit": "accesskit",
    "accesskit_consumer": "accesskit",
    "accesskit_windows": "accesskit",
    "accesskit_winit": "accesskit",
    "clipboard-win": "clipboard-win",
    "com-scrape-types": "com-scrape-types",
    "dasp_sample": "dasp-sample",
    "ecolor": "egui",
    "eframe": "egui",
    "egui": "egui",
    "egui-wgpu": "egui",
    "egui-winit": "egui",
    "egui_system_font_provider": "egui",
    "emath": "egui",
    "epaint": "egui",
    "profiling": "profiling",
    "spirv": "spirv",
}


def log(message: str) -> None:
    """控制台只打 ASCII：Windows 控制台默认代码页（cp936）打非 ASCII 会炸。"""
    print(message, flush=True)


def run(args: list[str], cwd: Path, exit_code: int) -> str:
    log("[collect] $ " + " ".join(args))
    try:
        proc = subprocess.run(
            args,
            cwd=str(cwd),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
            check=False,
        )
    except OSError as error:
        log(f"[collect] ERROR: cannot run {args[0]}: {error}")
        raise SystemExit(exit_code)
    if proc.returncode != 0:
        log(f"[collect] ERROR: {args[0]} 失败（退出码 {proc.returncode}）")
        for line in (proc.stderr or "").strip().splitlines():
            log("  " + line)
        raise SystemExit(exit_code)
    if proc.stderr.strip():
        for line in proc.stderr.strip().splitlines():
            log("[collect] cargo: " + line)
    return proc.stdout


def cargo_tree(cargo: str, repo: Path, package: str, features: list[str]) -> list[str]:
    args = [
        cargo,
        "tree",
        "--locked",
        "-p",
        package,
        "--edges",
        "normal",
        "--prefix",
        "none",
        "--format",
        "{p}|{l}|{r}",
    ]
    if features:
        args += ["--features", ",".join(features)]
    return run(args, repo, EXIT_CARGO_TREE).splitlines()


def cargo_metadata(cargo: str, repo: Path) -> dict:
    out = run([cargo, "metadata", "--locked", "--format-version", "1"], repo, EXIT_CARGO_METADATA)
    try:
        return json.loads(out)
    except json.JSONDecodeError as error:  # noqa: TRY003 - 手写错误信息更直白
        log(f"[collect] ERROR: cargo metadata 输出不是 JSON: {error}")
        raise SystemExit(EXIT_CARGO_METADATA)


PACKAGE_LINE_RE = re.compile(r"^(?P<name>\S+) v(?P<version>\S+?)(?: \((?P<extra>.*)\))?$")


def parse_tree(lines: list[str]) -> list[dict]:
    """把 `{p}|{l}|{r}` 的行解析成去重后的包列表（保持 cargo 给的顺序再排序）。"""
    seen: dict[tuple[str, str], dict] = {}
    for raw in lines:
        line = raw.strip()
        if not line:
            continue
        line = re.sub(r"\s+\(\*\)$", "", line)  # cargo 对「同一包里被重复依赖」的标记
        fields = line.split("|")
        head = fields[0].strip()
        license_expr = fields[1].strip() if len(fields) > 1 else ""
        repository = fields[2].strip() if len(fields) > 2 else ""
        match = PACKAGE_LINE_RE.match(head)
        if not match:
            log(f"[collect] ERROR: 读不懂 cargo tree 的行: {raw!r}")
            raise SystemExit(EXIT_PARSE)
        key = (match.group("name"), match.group("version"))
        entry = {
            "name": match.group("name"),
            "version": match.group("version"),
            "license": license_expr,
            "repository": repository,
            "tree_path": match.group("extra") or "",
        }
        # 同一个 name+version 出现多次时，优先保留带路径信息的那条。
        if key not in seen or (entry["tree_path"] and not seen[key]["tree_path"]):
            seen[key] = entry
    packages = list(seen.values())
    packages.sort(key=lambda item: (item["name"].lower(), item["version"]))
    log(f"[collect] dependencies (normal edges, default features): {len(packages)}")
    return packages


COPYLEFT_ID_RE = re.compile(r"(^|[^A-Z])A?L?GPL", re.IGNORECASE)


def is_copyleft_identifier(identifier: str) -> bool:
    """单个 SPDX 标识符是否是 copyleft（GPL / LGPL / AGPL 家族）。"""
    return bool(COPYLEFT_ID_RE.search(identifier.upper()))


def tokenize_spdx(expression: str) -> list[str]:
    return re.findall(r"\(|\)|[^\s()]+", expression or "")


def evaluate_spdx(expression: str, *, conjunct: bool = True) -> bool:
    """判断表达式是否**能**按宽松许可分发。

    - `A OR B`：选任意一支即可 → 有一支可用就通过；
    - `A AND B`：两份义务都要履行 → 每一支都必须可用；
    - 许可标识符：GPL/LGPL/AGPL 家族之外都算可用（含未知/空表达式）。

    典型用例：`self_cell` 是 `Apache-2.0 OR GPL-2.0-only`，双许可，我们走 Apache-2.0，
    可以分发；而 `mp3lame-encoder` 只有 LGPL，必须失败。
    """
    tokens = tokenize_spdx(expression)
    if not tokens:
        return True

    def parse(index: int) -> tuple[bool, int]:
        if tokens[index] == "(":
            value, index = parse(index + 1)
            if index < len(tokens) and tokens[index] == ")":
                index += 1
        else:
            identifier = tokens[index]
            value = not is_copyleft_identifier(identifier)
            index += 1
        while index < len(tokens) and tokens[index] in ("AND", "OR"):
            operator = tokens[index]
            right, index = parse(index + 1)
            value = (value and right) if operator == "AND" else (value or right)
        return value, index

    value, _ = parse(0)
    return value


def copyleft_identifiers(expression: str) -> list[str]:
    """表达式里出现过的 copyleft 许可标识符（用于报错/备注）。"""
    return sorted(
        {
            token
            for token in tokenize_spdx(expression)
            if token not in ("AND", "OR", "(", ")") and is_copyleft_identifier(token)
        }
    )


def is_license_file(path: Path, siblings: set[str]) -> bool:
    if not path.is_file():
        return False
    if LICENSE_NAME_RE.search(path.name):
        return True
    # 字体目录里的许可常常叫 Hack-Regular.txt 这种名字：同目录有 .ttf 就把 .txt 当许可处理。
    if path.suffix.lower() in (".txt", ".md") and any(name.lower().endswith(".ttf") for name in siblings):
        return True
    return False


def find_license_files(package_dir: Path, display_root: str) -> list[Path]:
    """在包源码目录里找许可/署名文件（最多两层，跳过 src/tests 之类的大目录）。"""
    found: list[Path] = []
    root_depth = len(package_dir.parts)
    for current, dirs, files in walk_limited(package_dir, max_depth=2):
        dirs[:] = sorted(d for d in dirs if d.lower() not in SKIP_DIR_NAMES)
        names = set(files)
        depth = len(current.parts) - root_depth
        if depth > 2:
            continue
        for name in sorted(names):
            path = current / name
            if not is_license_file(path, names):
                continue
            try:
                if path.stat().st_size > MAX_LICENSE_BYTES:
                    log(f"[collect] WARN: 跳过过大的许可候选 {display_root}/{current.name}/{name}")
                    continue
            except OSError:
                continue
            found.append(path)
    return found


def walk_limited(root: Path, max_depth: int):
    """广度受控的遍历：os.walk 的语义 + 深度上限。"""
    import os

    base = str(root)
    for current, dirs, files in os.walk(base):
        current_path = Path(current)
        depth = len(current_path.parts) - len(root.parts)
        if depth >= max_depth:
            dirs[:] = []  # 到深度上限就不再往下走
        yield current_path, dirs, files


def copy_package_licenses(package_dir: Path, dest_dir: Path, rust_rel: str) -> list[str]:
    files = find_license_files(package_dir, rust_rel)
    copied: list[str] = []
    for source in files:
        rel = source.relative_to(package_dir)
        target = dest_dir / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, target)
        copied.append(rel.as_posix())
    return copied


def write_index(
    out_dir: Path,
    package: str,
    entries: list[dict],
    file_count: int,
    mp3_crates: list[str],
    features: list[str],
) -> None:
    lines: list[str] = []
    lines.append("Motiflow 便携包 — Rust 依赖许可清单")
    lines.append("=" * 36)
    lines.append("")
    lines.append("本文件由 scripts/collect-rust-licenses.py 生成，不要手改。")
    lines.append("")
    lines.append("依赖闭包来源（与 motiflow.exe 实际链接的 crates 对应）：")
    lines.append(f"    cargo tree -p {package} --edges normal --prefix none")
    if features:
        lines.append("    （额外打开的 features：" + ",".join(features) + "）")
    else:
        lines.append("    （默认 features，即便携包实际编译的形态）")
    if mp3_crates:
        lines.append(
            "MP3 相关 crate：" + "、".join(mp3_crates) + "（宽松许可；编码不用 LGPL 的 LAME）"
        )
    else:
        lines.append("MP3 相关 crate：不在依赖闭包里")
    lines.append(f"第三方 crate 数：{len(entries)}    许可文本份数：{file_count}")
    lines.append("")
    lines.append("Motiflow 自己的 8 个 crate 是 MIT（见 MOTIFLOW-LICENSE.txt），不在下面列出。")
    lines.append("每条的「许可文本」是相对 LICENSES\\ 的路径；标注「上游未随 crate 打包」的，")
    lines.append("说明该 crate 的发布包里没有许可文件，请按给出的上游地址核对许可全文。")
    lines.append("")
    for entry in entries:
        lines.append("-" * 72)
        lines.append(f"{entry['name']} {entry['version']}")
        lines.append(f"  许可证    : {entry['license'] or '(该 crate 未在 Cargo 元数据里声明 license)'}")
        lines.append(f"  上游仓库  : {entry['repository'] or '(未声明)'}")
        if entry["kind"] == "vendored":
            lines.append(f"  类型      : vendored 源码（仓库内 {entry['source_dir']}）")
        elif entry.get("source_url"):
            # MPL-2.0 等许可要求二进制接收者能拿到对应源码；crates.io 的精确版本
            # tarball 就是可复现的源码获取方式。
            lines.append(f"  源码包    : {entry['source_url']}")
        if entry.get("copyleft_alternatives"):
            lines.append(
                "  备注      : 双许可，本包里按宽松分支分发；另一分支是 "
                + " / ".join(entry["copyleft_alternatives"])
            )
        if entry["files"]:
            for rel in entry["files"]:
                lines.append(f"  许可文本  : {entry['dest_rel']}/{rel}")
            if entry.get("license_source"):
                lines.append(f"  文本来源  : {entry['license_source']}")
        else:
            lines.append("  许可文本  : 缺失（上游未附，且没有固定副本）；打包必须失败")
    lines.append("")
    write_text(out_dir / "RUST-THIRD-PARTY.txt", "\n".join(lines))


def write_text(path: Path, content: str) -> None:
    # 带 BOM 的 UTF-8：Windows PowerShell 5.1 的 Get-Content 与记事本都认得。
    # 用 open() 而不是 Path.write_text()：后者的 newline 参数要 Python 3.10+，
    # 而这个脚本在 3.8 的机器上也应该能跑。
    path.parent.mkdir(parents=True, exist_ok=True)
    with open(path, "w", encoding="utf-8-sig", newline="\r\n") as handle:
        handle.write(content)


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(
        description="收集 Motiflow 默认构建依赖闭包的许可文本（供便携包使用）。"
    )
    parser.add_argument("--out", required=True, help="便携包的 LICENSES 目录（不存在会创建）")
    parser.add_argument("--repo", default=None, help="仓库根，默认取脚本所在目录的上一级")
    parser.add_argument("--package", default="motiflow-app", help="依赖闭包的根 package")
    parser.add_argument(
        "--features",
        action="append",
        default=[],
        help="额外打开的 features（默认不加；便携包就是默认构建的形态）",
    )
    parser.add_argument("--cargo", default="cargo", help="cargo 可执行文件路径")
    args = parser.parse_args(argv)

    repo = Path(args.repo).resolve() if args.repo else Path(__file__).resolve().parents[1]
    if not (repo / "Cargo.toml").is_file():
        log(f"[collect] ERROR: {repo} 下没有 Cargo.toml")
        return EXIT_IO

    out_dir = Path(args.out).resolve()
    try:
        out_dir.mkdir(parents=True, exist_ok=True)
    except OSError as error:
        log(f"[collect] ERROR: 建不了输出目录 {out_dir}: {error}")
        return EXIT_IO

    rust_root = out_dir / "RUST"
    if rust_root.exists():
        shutil.rmtree(rust_root)
    rust_root.mkdir(parents=True)

    tree_lines = cargo_tree(args.cargo, repo, args.package, args.features)
    packages = parse_tree(tree_lines)
    if not packages:
        log("[collect] ERROR: 依赖闭包是空的，肯定不对")
        return EXIT_PARSE

    metadata = cargo_metadata(args.cargo, repo)
    by_key: dict[tuple[str, str], dict] = {}
    workspace_ids = set(metadata.get("workspace_members") or [])
    for package in metadata.get("packages") or []:
        key = (package.get("name", ""), package.get("version", ""))
        by_key.setdefault(key, package)

    entries: list[dict] = []
    first_party: list[str] = []
    copyleft_hits: list[tuple[str, str, str, list[str]]] = []
    mp3_hits: list[str] = []
    missing_metadata: list[str] = []

    for package in packages:
        name = package["name"]
        version = package["version"]
        key = (name, version)

        if name.lower().startswith("mp3lame"):
            mp3_hits.append(f"{name} {version}")

        # 双许可（Apache-2.0 OR GPL-2.0-only 之类）只要有一支宽松就能分发；
        # 纯 LGPL/GPL 的（例如 mp3lame-encoder）必须让打包失败。
        copyleft_ids = copyleft_identifiers(package["license"])
        if not evaluate_spdx(package["license"]):
            copyleft_hits.append((name, version, package["license"], copyleft_ids))

        meta = by_key.get(key)
        if meta is None:
            missing_metadata.append(f"{name} {version}")
            continue
        if meta.get("id") in workspace_ids:
            first_party.append(f"{name} {version}")
            continue

        manifest = Path(meta.get("manifest_path") or "")
        source_dir = manifest.parent
        if not source_dir.is_dir():
            log(f"[collect] ERROR: 找不到 {name} {version} 的源码目录: {source_dir}")
            log("[collect]        先跑一次 `cargo fetch`（离线环境请配置好 registry 缓存）")
            return EXIT_IO

        is_registry = bool(meta.get("source"))
        dest_rel = f"RUST/{name}-{version}"
        dest_dir = out_dir / dest_rel
        dest_dir.mkdir(parents=True, exist_ok=True)
        try:
            copied = copy_package_licenses(source_dir, dest_dir, dest_rel)
        except OSError as error:
            log(f"[collect] ERROR: 复制 {name} {version} 的许可失败: {error}")
            return EXIT_IO
        license_source = ""
        if not copied:
            override = LICENSE_OVERRIDES.get(name)
            if override:
                override_dir = repo / "scripts" / "license-overrides" / override
                if override_dir.is_dir():
                    try:
                        copied = copy_package_licenses(override_dir, dest_dir, dest_rel)
                    except OSError as error:
                        log(f"[collect] ERROR: 复制 {name} {version} 的固定许可副本失败: {error}")
                        return EXIT_IO
                    if copied:
                        license_source = (
                            "crates.io 包未附；复制自固定上游版本的 "
                            f"scripts/license-overrides/{override}/"
                        )
        if not copied:
            dest_dir.rmdir()  # 没许可文本就别留空目录

        # license 字段以 Cargo 元数据为准（cargo tree 的 {l} 与它同源；空的话留空并告警）。
        license_expr = (meta.get("license") or package["license"] or "").strip()
        repository = (meta.get("repository") or package["repository"] or "").strip()
        # 清单会随包发出去，别把打包机的绝对路径写进去：仓库内的就用相对路径。
        try:
            display_source = source_dir.relative_to(repo).as_posix()
        except ValueError:
            display_source = str(source_dir)
        source_url = ""
        if is_registry:
            source_url = f"https://crates.io/api/v1/crates/{name}/{version}/download"
        entries.append(
            {
                "name": name,
                "version": version,
                "license": license_expr,
                "repository": repository,
                "kind": "registry" if is_registry else "vendored",
                "source_dir": display_source,
                "source_url": source_url,
                "dest_rel": dest_rel,
                "files": copied,
                "license_source": license_source,
                "copyleft_alternatives": copyleft_ids,
            }
        )
        if not is_registry:
            log(f"[collect] vendored package: {name} {version} <- {source_dir}")

    # ---- 硬性检查 ---------------------------------------------------------------
    if mp3_hits:
        log("[collect] ERROR: 依赖闭包里出现 LAME 绑定（LGPL）：")
        for hit in mp3_hits:
            log("  " + hit)
        log("[collect]        Motiflow 的 MP3 导出用纯 Rust 的 rusty_mp3（Apache-2.0）；")
        log("[collect]        如果谁把 LAME 又加了回来，便携包就不能直接分发了。")
        return EXIT_MP3LAME
    if copyleft_hits:
        log("[collect] ERROR: 依赖闭包里出现只能按 copyleft（LGPL/GPL/AGPL）分发的 crate：")
        for name, version, license, identifiers in copyleft_hits:
            log(f"  {name} {version}: {license or '(未声明)'}   [{', '.join(identifiers) or '?'}]")
        log("[collect]        便携包只分发 MIT/Apache/BSD/MPL 这类允许二进制再分发的许可；")
        log("[collect]        LGPL/GPL 需要额外的重新链接与源码提供义务，不能混进默认包。")
        return EXIT_COPYLEFT

    font_entries = [e for e in entries if "OFL" in e["license"].upper() or "UBUNTU-FONT" in e["license"].upper()]
    if font_entries:
        font_texts = [
            f"{entry['dest_rel']}/{rel}"
            for entry in font_entries
            for rel in entry["files"]
        ]
        required_font_texts = [
            path
            for path in font_texts
            if any(marker in path.upper() for marker in FONT_LICENSE_NAMES)
        ]
        if not required_font_texts:
            log("[collect] ERROR: 依赖闭包里有内嵌字体 crate，但没收集到 OFL/UFL 许可文本：")
            for entry in font_entries:
                log(f"  {entry['name']} {entry['version']}: {entry['license']}")
            log("[collect]        字体文件不用打包，但字体许可必须随包。检查 registry 源码目录。")
            return EXIT_FONT_LICENSE
        log(f"[collect] font licenses: {', '.join(font_texts)}")
    else:
        font_texts = []

    file_count = sum(len(entry["files"]) for entry in entries)
    missing_text = [f"{e['name']} {e['version']}" for e in entries if not e["files"]]
    unknown_license = [f"{e['name']} {e['version']}" for e in entries if not e["license"]]
    if missing_text:
        log("[collect] ERROR: 这些 crate 没有任何许可文本，不能生成合规的二进制包：")
        for item in missing_text:
            log("  " + item)
        log("[collect]        在 scripts/license-overrides/ 加固定上游许可副本，或移除该依赖。")
        return EXIT_LICENSE_TEXT
    mp3_crates = [
        f"{e['name']} {e['version']} ({e['license'] or '未声明'})"
        for e in entries
        if "mp3" in e["name"].lower() or "lame" in e["name"].lower()
    ]

    write_index(out_dir, args.package, entries, file_count, mp3_crates, args.features)

    summary = {
        "package": args.package,
        "features": args.features,
        "crates": len(entries),
        "license_files": file_count,
        "missing_text": len(missing_text),
        "missing_text_crates": missing_text,
        "unknown_license": unknown_license,
        "first_party": first_party,
        "font_license_files": font_texts,
        "mp3_crates": mp3_crates,
    }
    with open(out_dir / "RUST" / "summary.json", "w", encoding="utf-8", newline="\n") as handle:
        handle.write(json.dumps(summary, indent=2, ensure_ascii=True) + "\n")

    log(
        f"[collect] OK crates={len(entries)} license_files={file_count} "
        f"missing_text={len(missing_text)} first_party={len(first_party)}"
    )
    log("[collect] mp3 related crates: " + (", ".join(mp3_crates) if mp3_crates else "none"))
    if missing_metadata:
        log(f"[collect] WARN: 这些包在 cargo metadata 里找不到，已跳过: {', '.join(missing_metadata)}")
    if unknown_license:
        log(f"[collect] WARN: 这些 crate 没声明 license，清单里已标注: {', '.join(unknown_license)}")
    return 0


if __name__ == "__main__":
    try:
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")  # type: ignore[attr-defined]
        sys.stderr.reconfigure(encoding="utf-8", errors="replace")  # type: ignore[attr-defined]
    except (AttributeError, ValueError):
        pass
    raise SystemExit(main(sys.argv[1:]))