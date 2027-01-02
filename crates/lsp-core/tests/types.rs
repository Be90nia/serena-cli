use lsp_core::types::*;

#[test]
fn symbol_kind_maps_number() {
    assert!(matches!(SymbolKindTag::from_lsp(6), SymbolKindTag::Method));
    assert!(matches!(
        SymbolKindTag::from_lsp(99),
        SymbolKindTag::Other(99)
    ));
}

#[test]
fn symbol_hit_serializes_flat() {
    let hit = SymbolHit {
        name: "main".into(),
        kind: SymbolKindTag::Function,
        uri: "file:///p/main.cpp".into(),
        range: Default::default(),
        selection_range: None,
        container: None,
    };
    let j = serde_json::to_string(&hit).unwrap();
    assert!(j.contains("\"name\":\"main\""));
    // bd serena-rust-ee6r：None 省略（wire additive，Flat/mock 形态不出现键）。
    assert!(!j.contains("selectionRange"), "{j}");
}

/// bd serena-rust-ee6r：Some 时 wire 键 = camelCase `selectionRange`（上游
/// UnifiedSymbolInformation parity 双字段）。
#[test]
fn symbol_hit_serializes_selection_range_when_present() {
    let hit = SymbolHit {
        name: "spawn".into(),
        kind: SymbolKindTag::Function,
        uri: "file:///p/main.rs".into(),
        range: Default::default(),
        selection_range: Some(lsp_types::Range {
            start: lsp_types::Position::new(14, 7),
            end: lsp_types::Position::new(14, 12),
        }),
        container: None,
    };
    let j = serde_json::to_string(&hit).unwrap();
    assert!(
        j.contains("\"selectionRange\":{\"start\":{\"line\":14,\"character\":7}"),
        "{j}"
    );
}

/// bd P2-2：kind wire 统一字符串形态——收窄变体给专名，未收窄 LSP 线号给上游
/// 名字（不再 `{"Other":13}` enum 泄漏），表外号码回退 `Other(n)`。
#[test]
fn symbol_kind_serializes_as_plain_string() {
    assert_eq!(
        serde_json::to_value(SymbolKindTag::Function).unwrap(),
        serde_json::json!("Function")
    );
    assert_eq!(
        serde_json::to_value(SymbolKindTag::Other(23)).unwrap(),
        serde_json::json!("Struct")
    );
    assert_eq!(
        serde_json::to_value(SymbolKindTag::Other(13)).unwrap(),
        serde_json::json!("Variable")
    );
    assert_eq!(
        serde_json::to_value(SymbolKindTag::Other(99)).unwrap(),
        serde_json::json!("Other(99)")
    );
}
