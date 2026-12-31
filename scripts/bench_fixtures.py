#!/usr/bin/env python3
"""bench_fixtures.py — 冷启动基准 fixture 生成器（wave4 §C2 步骤 1，幂等）。

生成 %TEMP%\\serena-bench\\<lang>\\ 最小工程。幂等 = 每次先删该语言目录再全量
重写，内容只由 FIXTURES 决定，重跑逐字节一致。cargo fixture 禁放本仓
workspace 内（workspace 内散文件 → cargo metadata 失败 → 语义层静默全死，
memory 实锤坑），故落 TEMP 仓外。

每语言必须含（plan §C2 通用硬规则）：1 个类型声明 + 1 个函数 + 1 处跨文件
引用 + 入口 wire（探针文件被入口引用，防 wait-ready 的 orphan-file 假阴性）。
无跨文件语义的语言（yaml/html/docker/markdown/json/toml 等）按硬规则③用
注释型/原生引用形态声明。

CLI:
  python scripts/bench_fixtures.py [--langs rust,typescript] [--print-tree]
      [--root DIR]      # 默认 %TEMP%/serena-bench
  --print-tree 打印计划文件树并对已落盘目录做 diff 校验（[MISSING]/[EXTRA]，
  有差异 exit 1）——写完 fixture 后的自检入口。
"""

from __future__ import annotations

import argparse
import shutil
import sys
import tempfile
from pathlib import Path
from typing import TypedDict

# svelte 用真实 svelte 形态（§0.6-7 硬性：.svelte 含 <script> 与 {expr} 插值
# markup，禁 vue 双括号形态占位）；vue/astro 各自保留本框架原生插值语法。
# vue/svelte/astro 三个混合 LS 共用同一 lib.ts 伴生形态（TS companion）。
_LIB_TS = """export interface Widget {
  label: string;
}

export function make(): Widget {
  return { label: "bench" };
}
"""
_PKG_JSON = '{\n  "name": "benchapp",\n  "private": true\n}\n'
_TSCONFIG = '{\n  "compilerOptions": {\n    "strict": true,\n    "module": "commonjs",\n    "target": "es2020"\n  },\n  "include": ["src"]\n}\n'


class Spec(TypedDict):
    probe: str  # wait-ready --file 探针（相对 fixture 根）
    note: str  # 形态依据（plan §C2 步骤 1 矩阵 + §0.6-6/7 补丁）
    files: dict[str, str]  # relpath -> content（@@ROOT@@ 写盘时替换为 fixture 目录 posix 路径）


def _clangd_files() -> dict[str, str]:
    """c/cpp 共用（plan 矩阵合并一行；两语言各自独立目录，互不共享文件）。"""
    return {
        "main.cpp": (
            '#include "helper.hpp"\n\nstruct Widget {\n    int run();\n};\n\n'
            "int Widget::run() {\n    return helper();\n}\n\nint main() {\n    return Widget{}.run();\n}\n"
        ),
        "helper.hpp": "int helper();\n",
        "helper.cpp": '#include "helper.hpp"\n\nint helper() {\n    return 1;\n}\n',
        "compile_commands.json": (
            '[\n  {\n    "directory": "@@ROOT@@",\n    "command": "c++ -std=c++17 -c main.cpp",\n    "file": "main.cpp"\n  },\n'
            '  {\n    "directory": "@@ROOT@@",\n    "command": "c++ -std=c++17 -c helper.cpp",\n    "file": "helper.cpp"\n  }\n]\n'
        ),
    }


_CLANGD_NOTE = (
    "clangd 靠 compile_commands.json 定位 TU（@@ROOT@@ 写入真实 fixture 目录）；"
    "跨文件 ref = main.cpp include helper.hpp 并调 helper()。"
)

FIXTURES: dict[str, Spec] = {
    "rust": {
        "probe": "src/lib.rs",
        "note": (
            "RA 走 cargo metadata：无 workspace 段；fixture 落 TEMP 仓外"
            "（workspace 内散文件 → cargo metadata 失败 → 语义层静默全死）。"
            "version 为 cargo 清单必填——plan 原文只写 name+edition，缺 version"
            " 会让 cargo 解析直接失败，故补 0.1.0（Δ）。跨文件 ref = lib.rs 调"
            " helper.rs 的 helper()，main.rs use benchapp::Widget 完成 wire。"
        ),
        "files": {
            "Cargo.toml": '[package]\nname = "benchapp"\nversion = "0.1.0"\nedition = "2021"\n',
            "src/lib.rs": (
                "pub mod helper;\n\npub struct Widget;\n\nimpl Widget {\n    pub fn run(&self) -> u32 {\n        helper()\n    }\n}\n"
            ),
            "src/helper.rs": "pub fn helper() -> u32 {\n    1\n}\n",
            "src/main.rs": "use benchapp::Widget;\n\nfn main() {\n    Widget.run();\n}\n",
        },
    },
    "typescript": {
        "probe": "src/index.ts",
        "note": (
            "tsserver 语义层需 tsconfig include 覆盖探针文件；跨文件 ref 双向"
            "（index.ts import Box / box.ts implements Shape）；box.ts 反向"
            " import index 完成 wire。"
        ),
        "files": {
            "package.json": _PKG_JSON,
            "tsconfig.json": _TSCONFIG,
            "src/index.ts": (
                'import { Box } from "./box";\n\nexport interface Shape {\n  area(): number;\n}\n\n'
                "export function make(): Shape {\n  return new Box(2);\n}\n"
            ),
            "src/box.ts": (
                'import { Shape } from "./index";\n\nexport class Box implements Shape {\n'
                "  constructor(private s: number) {}\n  area(): number {\n    return this.s * this.s;\n  }\n}\n"
            ),
        },
    },
    "javascript": {
        "probe": "src/index.js",
        "note": (
            "同 TS 形态但 .js + // @ts-check；用 jsconfig.json checkJs——"
            "tsconfig 无 allowJs 会把 .js 排除出项目 → 探针 orphan 假阴性。"
            "跨文件 ref = require('./box') / extends Shape（JSDoc 类型声明）。"
        ),
        "files": {
            "package.json": _PKG_JSON,
            "jsconfig.json": (
                '{\n  "compilerOptions": {\n    "checkJs": true,\n    "strict": true,\n    "module": "commonjs",\n'
                '    "target": "es2020"\n  },\n  "include": ["src"]\n}\n'
            ),
            "src/index.js": (
                '// @ts-check\n"use strict";\n\nconst { Box } = require("./box");\n\n'
                "/** 入口类型声明（JSDoc class） */\nclass Shape {\n  /** @returns {number} */\n  area() {\n    return 0;\n  }\n}\n\n"
                "/**\n * @returns {Box}\n */\nfunction make() {\n  return new Box(2);\n}\n\nmodule.exports = { Shape, make };\n"
            ),
            "src/box.js": (
                '// @ts-check\n"use strict";\n\nconst { Shape } = require("./index");\n\n'
                "class Box extends Shape {\n  /** @param {number} s */\n  constructor(s) {\n    super();\n    this.s = s;\n  }\n\n"
                "  /** @returns {number} */\n  area() {\n    return this.s * this.s;\n  }\n}\n\nmodule.exports = { Box };\n"
            ),
        },
    },
    "python": {
        "probe": "benchapp/core.py",
        "note": (
            "pyright 按源码树解析；跨文件 ref = core.py 调 helper.py，"
            "__init__.py 再导出 + main.py wire（防 orphan 假阴性）。"
        ),
        "files": {
            "pyproject.toml": '[project]\nname = "benchapp"\nversion = "0.1.0"\n',
            "benchapp/__init__.py": 'from .core import Widget\n\n__all__ = ["Widget"]\n',
            "benchapp/core.py": "from .helper import helper\n\n\nclass Widget:\n    def run(self) -> int:\n        return helper()\n",
            "benchapp/helper.py": "def helper() -> int:\n    return 1\n",
            "main.py": "from benchapp import Widget\n\nprint(Widget().run())\n",
        },
    },
    "go": {
        "probe": "main.go",
        "note": "gopls 需 go.mod；同 package main 两文件，main.go 跨文件调 helper.go 的 helper()（tab 缩进 = gofmt 惯例）。",
        "files": {
            "go.mod": "module benchapp\n\ngo 1.21\n",
            "main.go": "package main\n\ntype Widget struct{}\n\nfunc (w Widget) Run() int {\n\treturn helper()\n}\n\nfunc main() {\n\t_ = Widget{}.Run()\n}\n",
            "helper.go": "package main\n\nfunc helper() int {\n\treturn 1\n}\n",
        },
    },
    "java": {
        "probe": "src/main/java/bench/App.java",
        "note": (
            "jdtls 需 maven 工程定位（pom 无依赖最小形态）；跨文件 ref = "
            "App.main new Widget()（App→Widget），run→helper 为同文件私有。"
            "HEAVY 阈值 120s。"
        ),
        "files": {
            "pom.xml": (
                '<?xml version="1.0" encoding="UTF-8"?>\n'
                '<project xmlns="http://maven.apache.org/POM/4.0.0"\n'
                '         xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"\n'
                '         xsi:schemaLocation="http://maven.apache.org/POM/4.0.0 http://maven.apache.org/xsd/maven-4.0.0.xsd">\n'
                "  <modelVersion>4.0.0</modelVersion>\n  <groupId>bench</groupId>\n  <artifactId>benchapp</artifactId>\n"
                "  <version>0.1.0</version>\n  <properties>\n    <maven.compiler.source>17</maven.compiler.source>\n"
                "    <maven.compiler.target>17</maven.compiler.target>\n  </properties>\n</project>\n"
            ),
            "src/main/java/bench/App.java": (
                "package bench;\n\npublic class App {\n    public static void main(String[] args) {\n        new Widget().run();\n    }\n}\n"
            ),
            "src/main/java/bench/Widget.java": (
                "package bench;\n\npublic class Widget {\n    public int run() {\n        return helper();\n    }\n\n    private int helper() {\n        return 1;\n    }\n}\n"
            ),
        },
    },
    "csharp": {
        "probe": "Program.cs",
        "note": "csharp-ls 需 csproj 定位；跨文件 ref = Program.Main new Widget()（System.Console 全限定免 using）。HEAVY 阈值 120s。",
        "files": {
            "benchapp.csproj": (
                '<Project Sdk="Microsoft.NET.Sdk">\n\n  <PropertyGroup>\n    <OutputType>Exe</OutputType>\n'
                "    <TargetFramework>net8.0</TargetFramework>\n    <Nullable>enable</Nullable>\n  </PropertyGroup>\n\n</Project>\n"
            ),
            "Program.cs": (
                "class Program\n{\n    static void Main()\n    {\n        var w = new Widget();\n        System.Console.WriteLine(w.Run());\n    }\n}\n"
            ),
            "Widget.cs": "class Widget\n{\n    public int Run() => Helper();\n\n    private int Helper() => 1;\n}\n",
        },
    },
    "c": {"probe": "main.cpp", "note": _CLANGD_NOTE + " plan 矩阵 c/cpp 合并一行（.cpp 形态 clangd 通吃）；c 目录独立成盘。", "files": _clangd_files()},
    "cpp": {"probe": "main.cpp", "note": _CLANGD_NOTE + " plan 矩阵 c/cpp 合并一行；cpp 目录独立成盘。", "files": _clangd_files()},
    "bash": {
        "probe": "main.sh",
        "note": (
            "bash-language-server（+shellcheck 诊断）；source ./lib.sh 相对 cwd"
            " 解析，探针 hover 于 main.sh 对 helper 的调用；跨文件引用 = source"
            " 声明 + 函数调用。"
        ),
        "files": {
            "main.sh": "#!/usr/bin/env bash\nsource ./lib.sh\n\nmain() {\n    helper\n}\n\nmain\n",
            "lib.sh": "helper() {\n    echo 1\n}\n",
        },
    },
    "json": {
        "probe": "data.json",
        "note": "vscode-json-languageserver 单文件 schema 校验；JSON 无跨文件语义（硬规则③未列引用形态），schema.json 供 LS 侧校验面。",
        "files": {
            # bd serena-rust-lxwk 语义锚：data.json 挂 $schema 相对关联（D2 实证无
            # schema 时 hover 恒 null → semantic 相 180s DNF）；schema 侧补
            # description 供 hover 非空。既有内容只增不改。
            "data.json": '{\n  "$schema": "schema.json",\n  "widget": {\n    "run": 1\n  }\n}\n',
            "schema.json": (
                '{\n  "$schema": "http://json-schema.org/draft-07/schema#",\n  "title": "widget",\n  "type": "object",\n'
                '  "properties": {\n    "widget": {\n      "type": "object",\n      "description": "bench widget object (hover anchor)"\n    },\n'
                '    "run": {\n      "type": "integer",\n      "description": "run count (hover anchor)"\n    }\n  },\n'
                '  "required": ["run"]\n}\n'
            ),
        },
    },
    "powershell": {
        "probe": "main.ps1",
        "note": "PowerShellEditorServices；dot-source（. ./lib.ps1）跨文件函数引用（Invoke-Widget 定义于 lib.ps1）。",
        "files": {
            # bd serena-rust-lxwk 语义锚：探针文件自身带函数定义（D2 实证纯
            # dot-source+调用文件 documentSymbol 恒 [] → symbol 相 180s DNF）。
            # 既有内容只增不改。
            "main.ps1": (
                '. "$PSScriptRoot/lib.ps1"\n\nInvoke-Widget\n\n'
                "function New-BenchItem {\n    param([string]$Name)\n    \"item: $Name\"\n}\n\n"
                "New-BenchItem bench | Out-Null\n"
            ),
            "lib.ps1": "function Invoke-Widget {\n    return 1\n}\n",
        },
    },
    "vue": {
        "probe": "src/App.vue",
        "note": (
            "vue-language-server（volar 混合 + TS 伴生）；真实 SFC 形态"
            ' <script setup lang="ts"> + {{ }} 插值；跨文件 ref = App.vue'
            " import ./lib。"
        ),
        "files": {
            "package.json": _PKG_JSON,
            "tsconfig.json": _TSCONFIG,
            "src/App.vue": (
                '<script setup lang="ts">\nimport { make } from "./lib";\n\nconst s = make();\n</script>\n\n'
                "<template>\n  <div>{{ s.label }}</div>\n</template>\n"
            ),
            "src/lib.ts": _LIB_TS,
        },
    },
    "svelte": {
        "probe": "src/App.svelte",
        "note": (
            "svelteserver（svelte-language-server，TS 伴生混合）；真实 svelte"
            ' 形态（§0.6-7 硬性）：.svelte 含 <script lang="ts"> 与 {expr} 单'
            "括号插值 markup——禁 vue 双括号形态占位；跨文件 ref = import ./lib。"
        ),
        "files": {
            "package.json": _PKG_JSON,
            "tsconfig.json": _TSCONFIG,
            "src/App.svelte": (
                '<script lang="ts">\n  import { make } from "./lib";\n\n  const s = make();\n</script>\n\n'
                "<main>\n  <h1>{s.label}</h1>\n</main>\n"
            ),
            "src/lib.ts": _LIB_TS,
        },
    },
    "astro": {
        "probe": "src/pages/index.astro",
        "note": (
            "astro-ls（混合 TS 伴生）；真实 astro 形态 = --- frontmatter 块 "
            "import + markup；跨文件 ref = import ../lib。"
        ),
        "files": {
            "package.json": _PKG_JSON,
            "src/pages/index.astro": (
                '---\nimport { make } from "../lib";\n\nconst s = make();\n---\n\n<html>\n  <body>{s.label}</body>\n</html>\n'
            ),
            "src/lib.ts": _LIB_TS,
        },
    },
    "yaml": {
        "probe": "main.yaml",
        "note": "yaml-language-server 无跨文件语义 → 引用用注释声明（硬规则③）；锚点 &defaults / 别名 *defaults + 顶层/嵌套 map 齐备。",
        "files": {
            # bd serena-rust-lxwk 语义锚：modeline 挂 $schema（D2 实证 schema-less
            # 时 hover 恒 null → semantic 相 180s DNF）+ bench.schema.json 供键级
            # description。既有内容只增不改。
            "main.yaml": (
                "# yaml-language-server: $schema=bench.schema.json\n"
                "# cross-file note: sibling lib.yaml defines shared_defaults"
                " (YAML LS 无跨文件语义，注释型声明)\n"
                "defaults: &defaults\n  run: 1\n  mode: fast\nwidget:\n  settings: *defaults\n  nested:\n    deep:\n      key: value\n"
            ),
            "lib.yaml": "shared_defaults:\n  run: 1\n  mode: fast\n",
            "bench.schema.json": (
                '{\n  "type": "object",\n  "properties": {\n'
                '    "defaults": {\n      "type": "object",\n      "description": "anchored defaults block (hover anchor)",\n'
                '      "properties": {\n'
                '        "run": {\n          "type": "integer",\n          "description": "run count (hover anchor)"\n        },\n'
                '        "mode": {\n          "type": "string",\n          "description": "mode name (hover anchor)"\n        }\n'
                '      }\n    },\n'
                '    "widget": {\n      "type": "object",\n      "description": "widget settings (hover anchor)",\n'
                '      "properties": {\n'
                '        "settings": {\n          "type": "object",\n          "description": "aliased defaults (hover anchor)"\n        },\n'
                '        "nested": {\n          "type": "object",\n          "description": "nested mapping (hover anchor)",\n'
                '          "properties": {\n'
                '            "deep": {\n              "type": "object",\n              "description": "deep mapping (hover anchor)",\n'
                '              "properties": {\n'
                '                "key": {\n                  "type": "string",\n                  "description": "deep key (hover anchor)"\n'
                '                }\n'
                '              }\n'
                '            }\n'
                '          }\n'
                '        }\n'
                '      }\n'
                '    }\n'
                '  }\n}\n'
            ),
        },
    },
    "html": {
        "probe": "index.html",
        "note": (
            'vscode-html-language-server；跨文件引用为注释型 <script src="lib.html">'
            "（HTML LS 无跨文件语义）；含 id 锚点 + 自定义元素供补全/诊断。"
        ),
        "files": {
            "index.html": (
                '<!DOCTYPE html>\n<html lang="en">\n  <head>\n    <meta charset="utf-8" />\n    <title>benchapp</title>\n'
                '    <script src="lib.html"></script>\n  </head>\n  <body>\n    <div id="app">hello</div>\n'
                "    <custom-element></custom-element>\n  </body>\n</html>\n"
            ),
            "lib.html": '<div id="lib">library markup</div>\n',
        },
    },
    "css": {
        "probe": "main.css",
        "note": 'vscode-css-language-server；@import "lib.css" 是 css 原生跨文件语义；后代选择器 + @media 齐备。',
        "files": {
            "main.css": '@import "lib.css";\n\n.a .b {\n  color: red;\n}\n\n@media (min-width: 600px) {\n  .a .b {\n    color: blue;\n  }\n}\n',
            "lib.css": ".lib {\n  color: green;\n}\n",
        },
    },
    "sass": {
        "probe": "main.scss",
        "note": (
            "some-sass-language-server；@use \"lib\" → _lib.scss（下划线 partial"
            " 约定）+ lib.$accent 真跨文件引用；嵌套规则齐备。"
        ),
        "files": {
            "main.scss": '@use "lib";\n\n.a {\n  .b {\n    color: red;\n    border-color: lib.$accent;\n  }\n}\n',
            "_lib.scss": "$accent: green;\n\n.lib {\n  color: green;\n}\n",
        },
    },
    "sql": {
        "probe": "main.sql",
        "note": "sqls / pgls / sqls-mysql 三门共用本 fixture（plan 行注明变体门共用）；CREATE VIEW 引用同文件表 t（SQL LS 无跨文件语义）。",
        "files": {
            "main.sql": "CREATE TABLE t (id INT);\n\nCREATE VIEW v AS SELECT * FROM t;\n",
            "lib.sql": "CREATE TABLE lib_t (id INT);\n",
        },
    },
    "docker": {
        "probe": "Dockerfile",
        "note": "docker-langserver；COPY lib.Dockerfile 为注释型跨文件声明（硬规则③）；FROM/RUN 指令齐备。",
        "files": {
            "Dockerfile": "FROM alpine\n\nCOPY lib.Dockerfile /x\n\nRUN echo hi\n",
            "lib.Dockerfile": "FROM busybox\n",
        },
    },
    "markdown": {
        "probe": "README.md",
        "note": "marksman；[link](lib.md) 是 markdown 原生跨文件链接；标题层级 + fenced code block 齐备。",
        "files": {
            "README.md": "# Title\n\n## Section\n\nSee [link](lib.md).\n\n```bash\necho hi\n```\n",
            "lib.md": "# Library\n\nHelper notes.\n",
        },
    },
    "kotlin": {
        "probe": "Main.kt",
        "note": "fwcd kotlin-language-server；同目录同默认包 → helper() 跨文件解析（Main.kt→Lib.kt）。",
        "files": {
            "Main.kt": "class Widget {\n    fun run(): Int = helper()\n}\n\nfun main() {\n    println(Widget().run())\n}\n",
            "Lib.kt": "fun helper(): Int = 1\n",
        },
    },
    "nextflow": {
        "probe": "main.nf",
        "note": "nextflow-language-server（fat JAR，DSL2）；include { BAR } from './lib.nf' 真跨文件引用。",
        "files": {
            "main.nf": (
                "include { BAR } from './lib.nf'\n\nprocess FOO {\n    exec \"\"\"\n    println 'foo'\n    \"\"\"\n}\n\nworkflow {\n    FOO()\n    BAR()\n}\n"
            ),
            "lib.nf": "process BAR {\n    exec \"\"\"\n    println 'bar'\n    \"\"\"\n}\n",
        },
    },
    "php": {
        "probe": "index.php",
        "note": "intelephense；require __DIR__.'/lib.php' + helper() 真跨文件调用。",
        "files": {
            "index.php": "<?php\n\nrequire __DIR__ . '/lib.php';\n\nclass Widget\n{\n    public function run(): int\n    {\n        return helper();\n    }\n}\n",
            "lib.php": "<?php\n\nfunction helper(): int\n{\n    return 1;\n}\n",
        },
    },
    "lua": {
        "probe": "main.lua",
        "note": 'lua-language-server（LuaLS）；require("lib") → lib.lua，M.helper() 真跨文件。',
        "files": {
            "main.lua": 'local M = require("lib")\n\nlocal Widget = {}\n\nfunction Widget.run()\n    return M.helper()\nend\n\nreturn Widget\n',
            "lib.lua": "local M = {}\n\nfunction M.helper()\n    return 1\nend\n\nreturn M\n",
        },
    },
    "toml": {
        "probe": "main.toml",
        "note": "taplo；[package]/[dependencies]/[[bin]] 数组表齐备（taplo 无跨文件语义）。",
        "files": {
            "main.toml": '[package]\nname = "benchapp"\n\n[dependencies]\n\n[[bin]]\nname = "app"\npath = "main.rs"\n',
            "lib.toml": '[lib]\nname = "lib"\n',
        },
    },
    "terraform": {
        "probe": "main.tf",
        "note": "terraform-ls；module source 声明对 lib.tf 的引用（plan 原文形态，模块目录解析告警不影响语法探针）。",
        "files": {
            "main.tf": 'resource "null_resource" "a" {}\n\nmodule "m" {\n  source = "./lib.tf"\n}\n',
            "lib.tf": 'variable "enabled" {\n  default = true\n}\n',
        },
    },
    "cue": {
        "probe": "main.cue",
        "note": (
            "cue lsp（cue CLI 内置）；import \"lib\" + #Widget 定义 + & 约束合并"
            "齐备；cue 导入按目录解析，lib.cue 平铺时导入告警不影响 #Widget hover"
            " 探针。"
        ),
        "files": {
            "main.cue": 'package main\n\nimport "lib"\n\n#Widget: {\n\trun: int\n}\n\nw: #Widget & {run: lib.helper}\n',
            "lib.cue": "package lib\n\nhelper: 1\n",
            "cue.mod/module.cue": 'module: "bench.app"\n\nlanguage: {\n\tversion: "v0.9.0"\n}\n',
        },
    },
    "ansible": {
        "probe": "main.yml",
        "note": (
            "ansible-language-server；roles: [lib] 按角色目录约定引用 "
            "roles/lib/tasks/main.yml（约定型跨文件）；hosts/tasks/debug 模块"
            "结构齐备。"
        ),
        "files": {
            "main.yml": "- hosts: all\n  roles:\n    - lib\n  tasks:\n    - name: greet\n      debug:\n        msg: hi\n",
            "roles/lib/tasks/main.yml": "- name: lib task\n  debug:\n    msg: from lib\n",
        },
    },
    "regal": {
        "probe": "main.rego",
        "note": "regal（OPA Rego LS）；import data.lib + lib.helper 真跨文件（同包层级）；v0 规则头形态。",
        "files": {
            "main.rego": "package bench\n\nimport data.lib\n\nallow {\n    lib.helper\n}\n",
            "lib.rego": "package lib\n\nhelper := true\n",
        },
    },
    "deno": {
        "probe": "main.ts",
        "note": (
            "deno lsp；同 TS fixture 构造（interface+函数+跨文件 import）+ "
            "deno.json imports（--lang deno 显式路由的工程标记）。"
        ),
        "files": {
            "main.ts": (
                'import { helper } from "./lib";\n\nexport interface Shape {\n  area(): number;\n}\n\n'
                "export function make(): Shape {\n  return { area: () => helper() };\n}\n"
            ),
            "lib.ts": "export function helper(): number {\n  return 1;\n}\n",
            "deno.json": '{\n  "imports": {}\n}\n',
        },
    },
    "zls": {
        "probe": "main.zig",
        "note": 'zls；@import("lib.zig").helper 真跨文件；std.debug.print 用到 std 与 helper（防未使用告警）。',
        "files": {
            "main.zig": 'const std = @import("std");\nconst helper = @import("lib.zig").helper;\n\npub fn main() void {\n    std.debug.print("{d}\\n", .{helper()});\n}\n',
            "lib.zig": "pub fn helper() i32 {\n    return 1;\n}\n",
        },
    },
    "gleam": {
        "probe": "main.gleam",
        "note": "gleam lsp（编译器内置 gleam lsp）；import lib → lib.helper() 真跨文件；pub type 声明齐备。",
        "files": {
            "main.gleam": "import lib\n\npub type Widget {\n  Widget\n}\n\npub fn run() -> Int {\n  lib.helper()\n}\n",
            "lib.gleam": "pub fn helper() -> Int {\n  1\n}\n",
        },
    },
    "dart": {
        "probe": "main.dart",
        "note": "dart analysis server（dart language-server）；import 'lib.dart' → helper() 真跨文件；pubspec.yaml 为 dart 工程标记。",
        "files": {
            "main.dart": "import 'lib.dart';\n\nclass Widget {\n  int run() => helper();\n}\n\nvoid main() {\n  print(Widget().run());\n}\n",
            "lib.dart": "int helper() => 1;\n",
            "pubspec.yaml": "name: benchapp\nenvironment:\n  sdk: ^3.0.0\n",
        },
    },
    "metals": {
        "probe": "src/main/scala/Main.scala",
        "note": (
            "metals（Scala，经 sbt BSP）重索引型 → HEAVY 阈值 120s；跨文件 ref"
            " = Main.scala new Widget()，Widget.run 调 Lib.helper（Lib.scala）。"
        ),
        "files": {
            "build.sbt": 'ThisBuild / scalaVersion := "2.13.14"\n',
            "src/main/scala/Main.scala": (
                "object Main {\n  def main(args: Array[String]): Unit = {\n    println(new Widget().run)\n  }\n}\n"
            ),
            "src/main/scala/Lib.scala": (
                "object Lib {\n  def helper: Int = 1\n}\n\nclass Widget {\n  def run: Int = Lib.helper\n}\n"
            ),
        },
    },
    "lean": {
        "probe": "Main.lean",
        "note": "lean --server（经 elan 的 lean 工具链）；import Lib + Lib.helper 真跨文件；lakefile.lean 为工程标记。",
        "files": {
            "Main.lean": "import Lib\n\ndef run : Nat := Lib.helper\n\ndef main : IO Unit := IO.println (toString run)\n",
            "Lib.lean": "namespace Lib\n\ndef helper : Nat := 1\n\nend Lib\n",
            "lakefile.lean": "import Lake\nopen Lake DSL\n\npackage «benchapp»\n\n@[default_target]\nlean_exe «benchapp»\n",
        },
    },
    "haskell": {
        "probe": "Main.hs",
        "note": "HLS；import Lib + helper 真跨文件；app.cabal 供 HLS 定位组件（main-is/other-modules 齐备）。",
        "files": {
            "Main.hs": "module Main where\n\nimport Lib\n\nmain :: IO ()\nmain = print (helper 1)\n",
            "Lib.hs": "module Lib where\n\nhelper :: Int -> Int\nhelper n = n + 1\n",
            "app.cabal": (
                "cabal-version: 2.4\nname: benchapp\nversion: 0.1.0\n\nexecutable benchapp\n    main-is: Main.hs\n"
                "    other-modules: Lib\n    hs-source-dirs: .\n    build-depends: base\n    default-language: Haskell2010\n"
            ),
        },
    },
    "erlang": {
        "probe": "main.erl",
        "note": "erlang_ls；lib:helper() 远程调用真跨文件；rebar.config 为工程标记。",
        "files": {
            "main.erl": "-module(main).\n\n-export([run/0]).\n\nrun() ->\n    lib:helper().\n",
            "lib.erl": "-module(lib).\n\n-export([helper/0]).\n\nhelper() ->\n    1.\n",
            "rebar.config": "{erl_opts, [debug_info]}.\n",
        },
    },
    "crystal": {
        "probe": "main.cr",
        "note": 'crystalline；require "./lib" + Lib.helper 真跨文件。',
        "files": {
            "main.cr": 'require "./lib"\n\nclass Widget\n  def run\n    Lib.helper\n  end\nend\n',
            "lib.cr": "module Lib\n  def self.helper\n    1\n  end\nend\n",
        },
    },
    "ocaml": {
        "probe": "main.ml",
        "note": "ocamllsp；Lib.helper 真跨文件（模块系统）；dune-project 为工程标记。",
        "files": {
            "main.ml": "let () = print_int (Lib.helper ())\n",
            "lib.ml": "let helper () = 1\n",
            "dune-project": "(lang dune 3.0)\n",
        },
    },
    "qml": {
        "probe": "main.qml",
        "note": (
            "qmlls（Qt 6 自带）；import QtQuick + Component.onCompleted 调 "
            "Lib.helper（qmldir 缺省时 Lib 不解析——plan 原文形态，语法层探针"
            "足够）。"
        ),
        "files": {
            "main.qml": "import QtQuick 2.15\n\nItem {\n    Component.onCompleted: Lib.helper()\n}\n",
            "lib.qml": "pragma Singleton\nimport QtQuick 2.15\n\nQtObject {\n    function helper() {\n        return 1\n    }\n}\n",
        },
    },
    "swift": {
        "probe": "main.swift",
        "note": (
            "sourcekit-lsp；macOS only（plan 注明 Windows NOT-INSTALLABLE）——"
            "doctor sourcekit-lsp 恒 miss → bench 自动 SKIP；fixture 仍真实生成"
            "供 macOS 侧复用。跨文件 ref = main.swift 调 lib.swift helper()。"
        ),
        "files": {
            "main.swift": "import Foundation\n\nstruct Widget {\n    func run() -> Int {\n        return helper()\n    }\n}\n",
            "lib.swift": "func helper() -> Int {\n    return 1\n}\n",
        },
    },
}


def default_root() -> Path:
    return Path(tempfile.gettempdir()) / "serena-bench"


def parse_langs(raw: str) -> list[str]:
    if raw.strip() == "all":
        return sorted(FIXTURES)
    langs = [s.strip() for s in raw.split(",") if s.strip()]
    bad = [l for l in langs if l not in FIXTURES]
    if bad:
        sys.exit(f"bench_fixtures: unknown langs {bad}; valid: {', '.join(sorted(FIXTURES))}")
    return langs


def write_fixtures(langs: list[str], root: Path) -> list[Path]:
    """删旧全量重写（幂等：内容只由 FIXTURES 决定）。返回各语言目录。"""
    written: list[Path] = []
    for lang in langs:
        fdir = root / lang
        shutil.rmtree(fdir, ignore_errors=True)
        for rel, content in FIXTURES[lang]["files"].items():
            path = fdir / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            text = content.replace("@@ROOT@@", fdir.as_posix())
            with open(path, "w", encoding="utf-8", newline="\n") as f:
                f.write(text)
        written.append(fdir)
    return written


def disk_diff(fdir: Path, spec: Spec) -> list[str]:
    """已落盘目录与计划的差异（--print-tree 自检）。目录不存在 → []。"""
    if not fdir.is_dir():
        return []
    want = set(spec["files"])
    have = {p.relative_to(fdir).as_posix() for p in fdir.rglob("*") if p.is_file()}
    return [f"[MISSING] {rel}" for rel in sorted(want - have)] + [f"[EXTRA] {rel}" for rel in sorted(have - want)]


def main(argv: list[str] | None = None) -> None:
    ap = argparse.ArgumentParser(description="冷启动基准 fixture 生成器（幂等，TEMP 仓外）")
    ap.add_argument("--langs", default="all", help="逗号分隔语言，或 all")
    ap.add_argument("--print-tree", action="store_true", help="打印计划树并对已落盘目录 diff 校验")
    ap.add_argument("--root", default=None, help="fixture 根目录覆盖（默认 %%TEMP%%/serena-bench）")
    a = ap.parse_args(argv)

    root = Path(a.root) if a.root else default_root()
    langs = parse_langs(a.langs)

    if a.print_tree:
        bad = False
        for lang in langs:
            spec = FIXTURES[lang]
            fdir = root / lang
            print(f"{lang} -> {fdir.as_posix()}  (probe: {spec['probe']})")
            for rel in sorted(spec["files"]):
                print(f"    {rel}" + ("   [probe]" if rel == spec["probe"] else ""))
            for line in disk_diff(fdir, spec):
                print(f"    {line}")
                bad = True
        sys.exit(1 if bad else 0)

    write_fixtures(langs, root)
    for lang in langs:
        print(f"ok {lang}: {len(FIXTURES[lang]['files'])} files -> {(root / lang).as_posix()}")


if __name__ == "__main__":
    main()
