//! RPC 参数 catalog —— `execute_tool` 所有分支名 + 参数表（手工列举）。
//!
//! 这是参数表的**唯一事实源**（P1 k32）。约束：
//! - 不破坏现有 wire / args 透传 —— catalog 是 read-time 校验 / 给 caller 看 schema 的，
//!   不是 write-time 反序列化门控（保持 `serde_json::Value` 自由 args 透传）。
//! - `tests/catalog.rs` 集成测试断言：(a) catalog 与 `execute_tool` match 分支一致；
//!   (b) catalog 包含所有 54 个工具。CI 失败即人工补。
//!
//! JSON Schema 风格：`args` 是对象，键 = 参数名；值含 `type`（string/number/bool/object/array）、
//! `required`（bool）、可选 `default`（JSON 字面量）、可选 `description`。
//!
//! 行为承诺（bd serena-rust-kx03，additive）：tool 级可选 `behaviors` 对象承载机器可读
//! 行为契约（`cli_flags` / `steps_order` / `zero_refs_degraded` / `ambiguity` /
//! `write_gate_predicate` 等）；单源在此，`tools-schema` 透传、SKILL 与枚举由对账测试锁定。
//!
//! ponytail：若未来工具参数需要更复杂校验（如条件必填），再升级 schema 引擎；
//! 当前 flat 列表 + 触发穷举对齐已经覆盖全部已知调用方。

// crate-level `#![recursion_limit = "512"]`（lib.rs）已为 json! 54 嵌套打开余量。

/// 返回 54 个工具的 RPC 参数 catalog。`Value::Object` → 可被任何 caller 序列化。
pub fn catalog() -> serde_json::Value {
    serde_json::json!({
        "$schema": "https://json-schema.org/draft-07/schema#",
        "title": "serena-rust RPC params catalog",
        "version": 1,
        "input_line_base": 1,
        "output_line_base": 1,
        "file_ref_format": "repo-relative-posix",
        "lsp_raw_supported": false,
        "symbol_kind_vocabulary": crate::wire_pos::SYMBOL_KIND_VOCABULARY,
        "completion_kind_vocabulary": crate::wire_pos::COMPLETION_KIND_VOCABULARY,
        "note": "read-time schema; execute_tool args 仍是自由 serde_json::Value; all CLI/wire line & col positions are 1-based; file identifiers use repo-relative POSIX paths (key `file`; URI/abs only under explicit lsp_raw, reserved); SymbolKind uses unified LSP 3.17 PascalCase vocabulary",
        "tools": {
            "overview": {
                "args": {
                    "file": {"type": "string", "required": true, "description": "repo-relative path"},
                    "_timeout_ms": {"type": "number", "required": false, "description": "per-call override (private)"},
                    "_index_timeout_ms": {"type": "number", "required": false, "description": "per-call override (private)"},
                    "_warmup_ms": {"type": "number", "required": false, "description": "batch2-A: semantic warmup budget override (private)"},
                    "_compact": {"type": "bool", "required": false, "default": true, "description": "compact envelope (private)"},
                    "_delta": {"type": "bool", "required": false, "default": false, "description": "incremental delta (private)"},
                    "_max_tokens": {"type": "number", "required": false, "description": "soft budget on list output (private)"},
                    "_compress": {"type": "bool", "required": false, "description": "strip container/kind (private)"},
                    "summary": {"type": "bool", "required": false, "default": false, "description": "bd kq6e: true → {summary, symbols} object with one-line kind histogram; default keeps bare array wire"}
                }
            },
            "symbol-tree": {
                "args": {
                    "dir": {"type": "string", "required": true},
                    "max_files": {"type": "number", "required": false, "default": 200, "description": "bd z0kg: absent → SERENA_DEFAULT_MAX_ITEMS env when set"},
                    "top_level": {"type": "bool", "required": false, "default": false, "description": "bd vro3: true → top-level symbols only per file (range-containment filter)"},
                    "grep": {"type": "string", "required": false, "description": "bd 6ooi: keep symbols whose name contains this substring (case-insensitive); entries with no matches omitted"},
                    "max_depth": {"type": "number", "required": false, "description": "bd 6ooi: keep symbols with containment-chain depth < N (top level = 0)"},
                    "files_only": {"type": "bool", "required": false, "default": false, "description": "bd 6ooi: true → file list only, zero LS calls"}
                }
            },
            "find-symbol": {
                "args": {
                    "query": {"type": "string", "required": true},
                    "limit": {"type": "number", "required": false, "default": 50, "description": "bd z0kg: absent → SERENA_DEFAULT_MAX_ITEMS env when set"},
                    "kind": {"type": "string", "required": false, "description": "bd w2b5 + xr4n: comma-separated SymbolKind filter (LSP PascalCase vocabulary, e.g. Function, Method, Class, Struct, Enum, Interface, Module, Namespace, Package, Field, Property, Variable, Constant, File; short aliases fn/mod/var/const also accepted)"},
                    "format": {"type": "string", "required": false, "default": "full", "description": "bd 51ib: brief = 'name file:line:col' strings (cheapest); full = default compact wire; json = full-fidelity"},
                    "lang": {"type": "string", "required": false, "description": "ADR-0016 (bd 0w42): global --lang single-LS override; when omitted, language evidence under root selects the LS set — multiple matching languages query all selected LS and merge as a union; no language evidence → BAD_ARGS requiring --lang"},
                    "_compact": {"type": "bool", "required": false, "default": true, "description": "(private)"},
                    "_delta": {"type": "bool", "required": false, "default": false, "description": "(private)"}
                },
                "behaviors": {
                    "cli_flags": ["--lang"],
                    "lang_arg": "lang",
                    "lang_filter": "override-single-ls-or-language-evidence",
                    "lang_omitted_strategy": "language-evidence → multi-LS union; no evidence → BAD_ARGS requiring --lang",
                    "empty_result": "semantic-pending while symbol index stage not proven (wait-ready --stage symbol); query-level timeout/error always degraded"
                }
            },
            "batch-read": {
                "args": {
                    "files": {"type": "array", "required": true, "description": "bd qre0: array of repo-relative paths to read in one call (cap 50)"},
                    "budget_tokens": {"type": "number", "required": false, "default": 2000, "description": "soft aggregate output budget; reading stops and marks truncated/skipped"}
                }
            },
            "signature-help": {
                "args": {
                    "file": {"type": "string", "required": true},
                    "line": {"type": "number", "required": true, "description": "1-based (CLI normalizes to internal LSP index)"},
                    "col": {"type": "number", "required": true, "description": "1-based (CLI normalizes to internal LSP index)"}
                }
            },
            "code-action": {
                "args": {
                    "file": {"type": "string", "required": true},
                    "line": {"type": "number", "required": true},
                    "col": {"type": "number", "required": true},
                    "kind": {"type": "string", "required": false, "description": "CodeActionKind filter"}
                }
            },
            "format": {
                "args": {
                    "file": {"type": "string", "required": true},
                    "tab_size": {"type": "number", "required": false},
                    "insert_spaces": {"type": "bool", "required": false}
                }
            },
            "format-range": {
                "args": {
                    "file": {"type": "string", "required": true},
                    "start_line": {"type": "number", "required": true, "description": "1-based (CLI normalizes to internal LSP index)"},
                    "start_col": {"type": "number", "required": true, "description": "1-based (CLI normalizes to internal LSP index)"},
                    "end_line": {"type": "number", "required": true, "description": "1-based (CLI normalizes to internal LSP index)"},
                    "end_col": {"type": "number", "required": true, "description": "1-based (CLI normalizes to internal LSP index)"},
                    "tab_size": {"type": "number", "required": false},
                    "insert_spaces": {"type": "bool", "required": false}
                }
            },
            "inlay-hint": {
                "args": {
                    "file": {"type": "string", "required": true},
                    "start_line": {"type": "number", "required": true, "description": "1-based (CLI normalizes to internal LSP index)"},
                    "end_line": {"type": "number", "required": true, "description": "1-based (CLI normalizes to internal LSP index)"}
                }
            },
            "document-highlight": {
                "args": {
                    "file": {"type": "string", "required": true},
                    "line": {"type": "number", "required": true},
                    "col": {"type": "number", "required": true}
                }
            },
            "folding-range": {
                "args": {"file": {"type": "string", "required": true}}
            },
            "semantic-tokens": {
                "args": {"file": {"type": "string", "required": true}}
            },
            "code-lens": {
                "args": {"file": {"type": "string", "required": true}}
            },
            "document-link": {
                "args": {"file": {"type": "string", "required": true}}
            },
            "call-hierarchy": {
                "args": {
                    "op": {"type": "string", "required": true, "description": "prepare | incoming | outgoing"},
                    "file": {"type": "string", "required": false, "description": "required when op=prepare"},
                    "line": {"type": "number", "required": false, "description": "required when op=prepare; 1-based (CLI normalizes to internal LSP index)"},
                    "col": {"type": "number", "required": false, "description": "required when op=prepare; 1-based (CLI normalizes to internal LSP index)"},
                    "item": {"type": "object", "required": false, "description": "CallHierarchyItem JSON (required when op=incoming|outgoing)"}
                }
            },
            "type-hierarchy": {
                "args": {
                    "op": {"type": "string", "required": true, "description": "prepare | supertypes | subtypes"},
                    "file": {"type": "string", "required": false, "description": "required when op=prepare"},
                    "line": {"type": "number", "required": false, "description": "required when op=prepare"},
                    "col": {"type": "number", "required": false, "description": "required when op=prepare"},
                    "item": {"type": "object", "required": false, "description": "TypeHierarchyItem JSON (required when op=supertypes|subtypes)"}
                }
            },
            "moniker": {
                "args": {
                    "file": {"type": "string", "required": true},
                    "line": {"type": "number", "required": true},
                    "col": {"type": "number", "required": true}
                }
            },
            "workspace-diagnostic": {
                "args": {}
            },
            "hover": {
                "args": {
                    "file": {"type": "string", "required": true},
                    "line": {"type": "number", "required": true},
                    "col": {"type": "number", "required": true}
                }
            },
            "diagnostics": {
                "args": {
                    "file": {"type": "string", "required": true},
                    "wait_gen": {"type": "number", "required": false, "description": "block until generation >= N (5s upper bound); N=0 returns the current snapshot immediately (a cold start's first pull still needs an LS round trip)"}
                }
            },
            "def": {
                "args": {
                    "file": {"type": "string", "required": true},
                    "line": {"type": "number", "required": true},
                    "col": {"type": "number", "required": true},
                    "_compact": {"type": "bool", "required": false, "default": true, "description": "(private)"}
                }
            },
            "containing-symbol": {
                "args": {
                    "file": {"type": "string", "required": true},
                    "line": {"type": "number", "required": true},
                    "col": {"type": "number", "required": true}
                }
            },
            "defining-symbol": {
                "args": {
                    "file": {"type": "string", "required": true},
                    "line": {"type": "number", "required": true},
                    "col": {"type": "number", "required": true}
                }
            },
            "refs": {
                "args": {
                    "file": {"type": "string", "required": true},
                    "line": {"type": "number", "required": true},
                    "col": {"type": "number", "required": true},
                    "_compact": {"type": "bool", "required": false, "default": true, "description": "(private)"},
                    "_delta": {"type": "bool", "required": false, "default": false, "description": "(private)"}
                }
            },
            "completion": {
                "args": {
                    "file": {"type": "string", "required": true},
                    "line": {"type": "number", "required": true},
                    "col": {"type": "number", "required": true},
                    "limit": {"type": "number", "required": false, "default": 5},
                    "trigger": {"type": "string", "required": false, "description": "trigger character (e.g. '.', ':')"}
                }
            },
            "find-implementations": {
                "args": {
                    "file": {"type": "string", "required": true},
                    "line": {"type": "number", "required": true},
                    "col": {"type": "number", "required": true},
                    "_compact": {"type": "bool", "required": false, "default": true, "description": "(private)"},
                    "_delta": {"type": "bool", "required": false, "default": false, "description": "(private)"}
                }
            },
            "search": {
                "args": {
                    "pattern": {"type": "string", "required": true},
                    "path_glob": {"type": "string", "required": false},
                    "max_results": {"type": "number", "required": false, "default": 50, "description": "bd z0kg: absent → SERENA_DEFAULT_MAX_ITEMS env when set; 批1-B default 50 防噪"},
                    "case_sensitive": {"type": "bool", "required": false, "default": false},
                    "comments_only": {"type": "bool", "required": false, "default": false, "description": "I: filter to comment lines only"},
                    "distinct_symbols": {"type": "bool", "required": false, "default": false, "description": "bd zpzw: keep first hit per enriched symbol name (symbol=null rows kept)"},
                    "exclude": {"type": "array[string]", "required": false, "default": [], "description": "glob list to skip (same syntax as path_glob), e.g. ['*_measure.py']"},
                    "no_ignore": {"type": "bool", "required": false, "default": false, "description": "escape hatch: include .gitignore'd files (.git/ and built-in ignore dirs still excluded)"},
                    "format": {"type": "string", "required": false, "default": "full", "description": "bd 51ib: brief = 'file:line:col: text' strings; full/json = default response (adds bd rsqq summary header)"}
                }
            },
            "symbol-body": {
                "args": {
                    "file": {"type": "string", "required": true},
                    "symbol": {"type": "string", "required": true},
                    "meta": {"type": "bool", "required": false, "default": false, "description": "bd b72k: true → aggregate object (doc/signature/location/prev_line/next_line; carries content_version for read-write lineage, bd serena-rust-1282); default keeps bare body string"}
                }
            },
            "edit-context": {
                "args": {
                    "file": {"type": "string", "required": false, "description": "bd serena-rust-vqdg: omit for direct --symbol lookup (heuristic chain: cache exact name -> prefix -> workspace/symbol; ambiguity -> warning names the chosen file)"},
                    "symbol": {"type": "string", "required": true},
                    "description": "B: body + callers + doc + tests in one call"
                }
            },
            "repo-map": {
                "args": {
                    "top_n": {"type": "number", "required": false, "default": 20, "description": "E: heat-ranked top-N symbol view (top N; heat-tier sorted); completeness fields: truncated = this tool's top_n cut, input_complete = upstream symbol-tree scan completeness, files_scanned/files_failed/errors passthrough, input_total for reconciliation with symbol-tree; CLI alias --max-symbols (distinct from global --max-tokens byte budget); bd z0kg: absent → SERENA_DEFAULT_MAX_ITEMS env when set"}
                }
            },
            "warm": {
                "args": {
                    "lang": {"type": "string", "required": true, "description": "M: pre-warm LS for language"},
                    "timeout_secs": {"type": "number", "required": false, "default": 30}
                }
            },
            "replace-body": {
                "args": {
                    "file": {"type": "string", "required": true},
                    "symbol": {"type": "string", "required": true},
                    "new_body": {"type": "string", "required": true},
                    "expected_version": {"type": "number", "required": false, "description": "bd serena-rust-1282: optional content_version from a prior read/write response; mismatch rejects with STALE_READ (hint: re-read then re-apply). Scope = daemon lifetime (reset on restart; external edits do not bump); responses carry current content_version"},
                    "line": {"type": "number", "required": false, "description": "GitHub issue #1: disambiguator (1-based; CLI normalizes to internal LSP index) — position inside the target symbol; bare-name matches >1 candidates reject with AMBIGUOUS_SYMBOL until given; a unique match is still position-checked"},
                    "col": {"type": "number", "required": false, "description": "GitHub issue #1: disambiguator (1-based; CLI normalizes to internal LSP index) — see line"}
                },
                "behaviors": {
                    "ambiguity": "reject",
                    "write_gate_predicate": "reject-when-pre-write-baseline-confirmed-errors",
                    "write_gate_reason": "file_already_broken"
                }
            },
            "rename-symbol": {
                "args": {
                    "file": {"type": "string", "required": true},
                    "line": {"type": "number", "required": true, "description": "1-based (CLI normalizes to internal LSP index)"},
                    "col": {"type": "number", "required": true, "description": "1-based (CLI normalizes to internal LSP index)"},
                    "new_name": {"type": "string", "required": true, "description": "non-empty, no whitespace"},
                    "residual_scan_limit": {"type": "number", "required": false, "default": 50, "description": "bd d66s/as1a: post-rename residual text scan hit cap (case-insensitive substring, ranked: exact-token hits first; string_literal_hits; orphan-file code refs included); 0 = skip scan; overflow → string_literal_truncated:true"},
                    "residual_scan_timeout_ms": {"type": "number", "required": false, "default": 10000, "description": "bd d66s: residual scan wall-clock budget; timeout → string_literal_truncated:true (list may be incomplete)"}
                }
            },
            "read-file": {
                "args": {
                    "file": {"type": "string", "required": true},
                    "start_line": {"type": "number", "required": false, "description": "1-based inclusive"},
                    "end_line": {"type": "number", "required": false, "description": "1-based inclusive"},
                    "no_clamp": {"type": "bool", "required": false, "default": false, "description": "bd 66al: true → strict bounds (end_line beyond EOF = BAD_ARGS); default clamps to EOF (bd mfxg)"},
                    "max_tokens": {"type": "number", "required": false, "description": "bd a14g: soft limit, content 截断按 4B/T 估算（预算 = n*4-32 字节，留余 metadata），超按整行砍（留半行丢），写 truncated:true/total_bytes/total_tokens；0 = BAD_ARGS rc=2（与 07u5 同形）"}
                }
            },
            "list-dir": {
                "args": {
                    "path": {"type": "string", "required": true},
                    "max_depth": {"type": "number", "required": false},
                    "max_entries": {"type": "number", "required": false, "default": 500, "description": "bd z0kg: absent → SERENA_DEFAULT_MAX_ITEMS env when set"}
                }
            },
            "find-file": {
                "args": {
                    "name_pattern": {"type": "string", "required": true},
                    "path_glob": {"type": "string", "required": false},
                    "max_results": {"type": "number", "required": false, "default": 200, "description": "bd z0kg: absent → SERENA_DEFAULT_MAX_ITEMS env when set"},
                    "hidden": {"type": "bool", "required": false, "default": false, "description": "bd serena-rust-v4tg: true → include dot-prefixed hidden files/dirs (built-in ignore table still applies)"},
                    "no_ignore": {"type": "bool", "required": false, "default": false, "description": "bd serena-rust-v4tg: escape hatch, bypass .gitignore/.ignore family (hidden and built-in ignore dirs still excluded, mirrors search)"},
                    "type": {"type": "array", "required": false, "default": [], "description": "bd serena-rust-v4tg: extension filter, repeatable, OR (e.g. [\"rs\"]; leading dot tolerated, case-insensitive)"}
                }
            },
            "find-referencing-symbols": {
                "args": {
                    "file": {"type": "string", "required": true},
                    "line": {"type": "number", "required": true},
                    "col": {"type": "number", "required": true},
                    "grouped": {"type": "bool", "required": false, "default": false},
                    "page": {"type": "number", "required": false, "default": 1, "description": "pagination, used when grouped=true"},
                    "page_size": {"type": "number", "required": false, "default": 20},
                    "_compact": {"type": "bool", "required": false, "default": true, "description": "(private)"},
                    "_debug_raw": {"type": "bool", "required": false, "default": false, "description": "bd aap4: true (or SERENA_DEBUG_RAW=1) → attach raw_lsp_response 200B snapshot on silent-empty with non-null LS response"}
                },
                "behaviors": {
                    "zero_refs_degraded": "semantic-only",
                    "zero_refs_unready_degraded": "semantic-pending",
                    "zero_refs_referent": "refs_excluding_self_empty",
                    "zero_refs_counts": ["raw_hits_empty", "refs_excluding_self_empty", "refs_excluding_self_count"]
                }
            },
            "find-referencing-code-snippets": {
                "args": {
                    "file": {"type": "string", "required": true},
                    "line": {"type": "number", "required": true},
                    "col": {"type": "number", "required": true},
                    "context_lines": {"type": "number", "required": false, "default": 3},
                    "max_results": {"type": "number", "required": false, "default": 50, "description": "bd z0kg: absent → SERENA_DEFAULT_MAX_ITEMS env when set"},
                    "_compact": {"type": "bool", "required": false, "default": true, "description": "(private)"},
                    "_debug_raw": {"type": "bool", "required": false, "default": false, "description": "bd aap4: true (or SERENA_DEBUG_RAW=1) → attach raw_lsp_response 200B snapshot on silent-empty with non-null LS response"}
                },
                "behaviors": {
                    "zero_refs_degraded": "semantic-only",
                    "zero_refs_unready_degraded": "semantic-pending",
                    "zero_refs_referent": "refs_excluding_self_empty",
                    "zero_refs_counts": ["raw_hits_empty", "refs_excluding_self_empty", "refs_excluding_self_count"]
                }
            },
            "replace-text-in-symbol": {
                "args": {
                    "file": {"type": "string", "required": true},
                    "symbol": {"type": "string", "required": true},
                    "old_text": {"type": "string", "required": true},
                    "new_text": {"type": "string", "required": true},
                    "expected_version": {"type": "number", "required": false, "description": "bd serena-rust-1282: optional content_version guard; mismatch rejects with STALE_READ (re-read then re-apply). Scope = daemon lifetime"},
                    "format_on_write": {"type": "bool", "required": false, "default": false, "description": "bd ou83: run textDocument/formatting on the file after a successful write and apply edits to disk (all write tools accept this)"},
                    "line": {"type": "number", "required": false, "description": "GitHub issue #1: disambiguator (1-based; CLI normalizes to internal LSP index) — position inside the target symbol; bare-name matches >1 candidates reject with AMBIGUOUS_SYMBOL until given"},
                    "col": {"type": "number", "required": false, "description": "GitHub issue #1: disambiguator (1-based; CLI normalizes to internal LSP index) — see line"}
                },
                "behaviors": {
                    "ambiguity": "reject",
                    "write_gate_predicate": "reject-when-pre-write-baseline-confirmed-errors",
                    "write_gate_reason": "file_already_broken"
                }
            },
            "insert-text-after-symbol": {
                "args": {
                    "file": {"type": "string", "required": true},
                    "symbol": {"type": "string", "required": true},
                    "text": {"type": "string", "required": true},
                    "expected_version": {"type": "number", "required": false, "description": "bd serena-rust-1282: optional content_version guard; mismatch rejects with STALE_READ (re-read then re-apply). Scope = daemon lifetime"},
                    "auto_indent": {"type": "bool", "required": false, "default": true, "description": "bd bt3h: indent continuation lines to the host symbol's indentation (set false to disable)"},
                    "format_on_write": {"type": "bool", "required": false, "default": false, "description": "bd ou83: format the file after a successful write"},
                    "line": {"type": "number", "required": false, "description": "GitHub issue #1: disambiguator (1-based; CLI normalizes to internal LSP index) — position inside the target symbol; bare-name matches >1 candidates reject with AMBIGUOUS_SYMBOL until given"},
                    "col": {"type": "number", "required": false, "description": "GitHub issue #1: disambiguator (1-based; CLI normalizes to internal LSP index) — see line"}
                },
                "behaviors": {
                    "ambiguity": "reject",
                    "write_gate_predicate": "reject-when-pre-write-baseline-confirmed-errors",
                    "write_gate_reason": "file_already_broken"
                }
            },
            "insert-text-before-symbol": {
                "args": {
                    "file": {"type": "string", "required": true},
                    "symbol": {"type": "string", "required": true},
                    "text": {"type": "string", "required": true},
                    "expected_version": {"type": "number", "required": false, "description": "bd serena-rust-1282: optional content_version guard; mismatch rejects with STALE_READ (re-read then re-apply). Scope = daemon lifetime"},
                    "auto_indent": {"type": "bool", "required": false, "default": true, "description": "bd bt3h: indent continuation lines to the host symbol's indentation (set false to disable)"},
                    "format_on_write": {"type": "bool", "required": false, "default": false, "description": "bd ou83: format the file after a successful write"},
                    "line": {"type": "number", "required": false, "description": "GitHub issue #1: disambiguator (1-based; CLI normalizes to internal LSP index) — position inside the target symbol; bare-name matches >1 candidates reject with AMBIGUOUS_SYMBOL until given"},
                    "col": {"type": "number", "required": false, "description": "GitHub issue #1: disambiguator (1-based; CLI normalizes to internal LSP index) — see line"}
                },
                "behaviors": {
                    "ambiguity": "reject",
                    "write_gate_predicate": "reject-when-pre-write-baseline-confirmed-errors",
                    "write_gate_reason": "file_already_broken"
                }
            },
            "delete-text-in-symbol": {
                "args": {
                    "file": {"type": "string", "required": true},
                    "symbol": {"type": "string", "required": true},
                    "start_line": {"type": "number", "required": true, "description": "1-based inclusive"},
                    "end_line": {"type": "number", "required": true, "description": "1-based inclusive"},
                    "expected_version": {"type": "number", "required": false, "description": "bd serena-rust-1282: optional content_version guard; mismatch rejects with STALE_READ (re-read then re-apply). Scope = daemon lifetime"},
                    "line": {"type": "number", "required": false, "description": "GitHub issue #1: disambiguator (1-based; CLI normalizes to internal LSP index) — position inside the target symbol; bare-name matches >1 candidates reject with AMBIGUOUS_SYMBOL until given"},
                    "col": {"type": "number", "required": false, "description": "GitHub issue #1: disambiguator (1-based; CLI normalizes to internal LSP index) — see line"}
                },
                "behaviors": {
                    "ambiguity": "reject",
                    "write_gate_predicate": "reject-when-pre-write-baseline-confirmed-errors",
                    "write_gate_reason": "file_already_broken"
                }
            },
            "safe-delete-symbol": {
                "args": {
                    "file": {"type": "string", "required": true},
                    "symbol": {"type": "string", "required": true}
                },
                "behaviors": {
                    "write_gate_predicate": "reject-when-pre-write-baseline-confirmed-errors",
                    "write_gate_reason": "file_already_broken"
                }
            },
            "insert-at-line": {
                "args": {
                    "file": {"type": "string", "required": true},
                    "line": {"type": "number", "required": true, "description": "1-based"},
                    "content": {"type": "string", "required": true},
                    "expected_hash": {"type": "string", "required": false, "description": "hash for write-conflict guard"},
                    "expected_version": {"type": "number", "required": false, "description": "bd serena-rust-1282: optional content_version guard; mismatch rejects with STALE_READ (re-read then re-apply). Scope = daemon lifetime"}
                }
            },
            "replace-lines": {
                "args": {
                    "file": {"type": "string", "required": true},
                    "start_line": {"type": "number", "required": true, "description": "1-based inclusive"},
                    "end_line": {"type": "number", "required": true, "description": "1-based inclusive"},
                    "content": {"type": "string", "required": true},
                    "expected_hash": {"type": "string", "required": false},
                    "expected_version": {"type": "number", "required": false, "description": "bd serena-rust-1282: optional content_version guard; mismatch rejects with STALE_READ (re-read then re-apply). Scope = daemon lifetime"}
                }
            },
            "delete-lines": {
                "args": {
                    "file": {"type": "string", "required": true},
                    "start_line": {"type": "number", "required": true, "description": "1-based inclusive"},
                    "end_line": {"type": "number", "required": true, "description": "1-based inclusive"},
                    "expected_hash": {"type": "string", "required": false},
                    "expected_version": {"type": "number", "required": false, "description": "bd serena-rust-1282: optional content_version guard; mismatch rejects with STALE_READ (re-read then re-apply). Scope = daemon lifetime"}
                }
            },
            "fuzzy-edit": {
                "args": {
                    "file": {"type": "string", "required": true, "description": "repo-relative path"},
                    "old_string": {"type": "string", "required": true, "description": "text to replace; must match uniquely (EOL-normalized, then whitespace-fuzzy) unless replace_all"},
                    "new_string": {"type": "string", "required": true, "description": "replacement; fuzzy hits get re-indented to the host anchor line, EOL follows the host dominant line ending"},
                    "replace_all": {"type": "bool", "required": false, "default": false, "description": "replace every occurrence (response carries replacements count); without it >1 occurrence rejects with a hit list"},
                    "exact": {"type": "bool", "required": false, "default": false, "description": "disable the fuzzy-whitespace layer (strict byte match only)"},
                    "expected_hash": {"type": "string", "required": false, "description": "hash from last read-file; mismatch rejects with WRITE_CONFLICT"},
                    "expected_version": {"type": "number", "required": false, "description": "bd serena-rust-1282: optional content_version guard; mismatch rejects with STALE_READ (re-read then re-apply). Scope = daemon lifetime"},
                    "format_on_write": {"type": "bool", "required": false, "default": false, "description": "bd ou83: run textDocument/formatting on the file after a successful write and apply edits to disk"}
                }
            },
            "create-text-file": {
                "args": {
                    "file": {"type": "string", "required": true, "description": "target path relative to project root; must NOT exist"},
                    "content": {"type": "string", "required": true, "description": "full file content"},
                    "expected_version": {"type": "number", "required": false, "description": "bd serena-rust-1282: optional content_version guard (new file = 0); mismatch rejects with STALE_READ. Scope = daemon lifetime"}
                }
            },
            "undo": {
                "args": {
                    "steps": {"type": "number", "required": false, "description": "number of transactions to roll back (default 1)"},
                    "list": {"type": "boolean", "required": false, "description": "list undo stack overview instead of rolling back"}
                },
                "behaviors": {
                    "cli_flags": ["--steps", "--list"],
                    "steps_order": "newest-first",
                    "txn_model": "one-write-one-txn-multi-file",
                    "txn_id": "monotonic-not-reused",
                    "redo_branch": "cleared-by-new-write",
                    "list_branch_fields": ["redo_branch_cleared_at", "evictions"],
                    "eviction_reasons": ["age", "count", "bytes", "cleared-by-new-write"]
                }
            },
            "redo": {
                "args": {
                    "steps": {"type": "number", "required": false, "default": 1, "description": "bd serena-rust-1cyr: number of undone transactions to replay (symmetric with undo --steps; default 1 = legacy single-step)"}
                },
                "behaviors": {
                    "cli_flags": ["--steps"],
                    "steps_order": "oldest-undone-first"
                }
            },
            "test": {
                "args": {
                    "target": {"type": "string", "required": true, "description": "test target: crate/test dir or test file path (relative to project root or absolute)"},
                    "name": {"type": "string", "required": false, "description": "test name filter (cargo test positional / npm passthrough)"}
                }
            },
            "diff": {
                "args": {
                    "txn_id": {"type": "number", "required": false, "description": "undo txn id (default: most recent active txn)"},
                    "patch": {"type": "boolean", "required": false, "description": "emit unified diff consumable by patch -p1 / git apply"}
                }
            },
            "find-test": {
                "args": {
                    "symbol": {"type": "string", "required": true, "description": "symbol name to locate tests for"}
                }
            },
            "recipe": {
                "args": {
                    "name": {"type": "string", "required": true, "description": "recipe: fix-bug|add-feature|rename|add-test|refactor-extract|refactor-rename|review-diff|explore"},
                    "pos": {"type": "array", "required": false, "description": "positional args; fix-bug/rename/refactor-extract = [file, sym], add-feature = [name], add-test/refactor-rename = [sym], explore = [file] (file, not a directory), review-diff = [txn-id]"},
                    "new_body": {"type": "string", "required": false, "description": "fix-bug: replacement function body (absent = analyze-only chain)"},
                    "to": {"type": "string", "required": false, "description": "rename / refactor-rename: new name"},
                    "as": {"type": "string", "required": false, "description": "refactor-extract: new fn name"},
                    "target": {"type": "string", "required": false, "description": "add-feature: stub target file (.rs)"},
                    "tests_file": {"type": "string", "required": false, "description": "add-feature: test file path (with tests)"},
                    "tests": {"type": "string", "required": false, "description": "add-feature: test code (with tests_file)"},
                    "run": {"type": "boolean", "required": false, "description": "add-test: run test backend after writing template"}
                }
            }
        }
    })
}

/// 工具名 → 参数表对象（catalog().tools 子集）。catalog.rs 测试用。
pub fn catalog_tool_names() -> Vec<String> {
    let v = catalog();
    let tools = v
        .get("tools")
        .and_then(|t| t.as_object())
        .expect("tools object");
    let mut names: Vec<String> = tools.keys().cloned().collect();
    names.sort();
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_is_valid_json_object() {
        let v = catalog();
        assert!(v.is_object(), "catalog must be JSON object");
        assert!(v.get("tools").and_then(|t| t.as_object()).is_some());
    }

    #[test]
    fn catalog_has_at_least_24_tools() {
        // 上游 32 个 wrapper 当前 supervisor 已实现 ~24+，catalog 必须 ≥24。
        let names = catalog_tool_names();
        assert!(
            names.len() >= 24,
            "catalog too small: {} tools (need ≥24); names = {names:?}",
            names.len()
        );
    }

    #[test]
    fn every_required_arg_has_no_default_and_every_default_arg_is_optional() {
        let v = catalog();
        let tools = v.get("tools").and_then(|t| t.as_object()).unwrap();
        for (tool_name, tool_def) in tools {
            let args = tool_def
                .get("args")
                .and_then(|a| a.as_object())
                .expect("args object");
            for (arg_name, arg_def) in args {
                let required = arg_def
                    .get("required")
                    .and_then(|r| r.as_bool())
                    .unwrap_or(false);
                let has_default = arg_def.get("default").is_some();
                if required {
                    assert!(
                        !has_default,
                        "tool `{tool_name}` arg `{arg_name}`: required=true must not carry a default"
                    );
                } else if has_default {
                    // optional + default 合法；确保 default 是合法 JSON。
                    let default = arg_def.get("default").unwrap();
                    assert!(
                        !default.is_null(),
                        "tool `{tool_name}` arg `{arg_name}`: default=null is meaningless"
                    );
                }
            }
        }
    }
}
