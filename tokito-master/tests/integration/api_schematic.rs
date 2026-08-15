//! Schematic document round-trip (embedded Postgres via pg-embed).

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tokito::models::{
    DocumentNetLabel, DocumentPin, DocumentPinAnchor, DocumentPoint, DocumentSymbol,
    DocumentWireSegment, ElectricalPinType, NetLabelKind, PinOrientation, SchematicDocument,
    SchematicSheet,
};
use tower::ServiceExt;
use uuid::Uuid;

async fn json_body(res: axum::response::Response) -> serde_json::Value {
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

fn non_empty_multisheet_document() -> SchematicDocument {
    let mut document = SchematicDocument::empty();
    document.sheets.push(SchematicSheet {
        id: "power".into(),
        name: "Power".into(),
        path: "/power".into(),
        page_size: tokito::models::PageSize::a3_landscape(),
        grid: 40.0,
        title_block: std::collections::BTreeMap::from([(
            "title".into(),
            "Power distribution".into(),
        )]),
    });
    for (ordinal, sheet_id, reference, y) in
        [(1_u128, "root", "U1", 0.0), (2_u128, "power", "U2", 200.0)]
    {
        let symbol_id = Uuid::from_u128(100 + ordinal);
        document.symbols.push(DocumentSymbol {
            id: symbol_id,
            sheet_id: sheet_id.into(),
            part_id: None,
            symbol_id: Some("Fixture:TwoPin".into()),
            ref_des: reference.into(),
            value: Some("fixture".into()),
            position: DocumentPoint { x: 200.0, y },
            rotation: 0.0,
            mirror: Default::default(),
            fields: Default::default(),
            footprint_ref: Some("Fixture:FP".into()),
            pins: vec![DocumentPin {
                key: Some("1".into()),
                number: Some("1".into()),
                name: "IN".into(),
                electrical_type: ElectricalPinType::Input,
                offset: DocumentPoint { x: -40.0, y: 0.0 },
                orientation: PinOrientation::Left,
                visible: true,
            }],
        });
        let wire_start = DocumentPoint { x: 160.0, y };
        document.wire_segments.push(DocumentWireSegment {
            start_hier: None,
            end_hier: None,
            id: Uuid::from_u128(200 + ordinal),
            sheet_id: sheet_id.into(),
            start: wire_start,
            end: DocumentPoint { x: 80.0, y },
            net_name: Some("GLOBAL_DATA".into()),
            net_id: Some(Uuid::from_u128(300)),
            start_pin: Some(DocumentPinAnchor {
                ref_des: reference.into(),
                pin_name: "1".into(),
                symbol_id: Some(symbol_id),
            }),
            end_pin: None,
        });
        document.net_labels.push(DocumentNetLabel {
            id: Uuid::from_u128(400 + ordinal),
            sheet_id: sheet_id.into(),
            name: "GLOBAL_DATA".into(),
            kind: NetLabelKind::Global,
            position: DocumentPoint { x: 80.0, y },
            orientation: PinOrientation::Right,
        });
    }
    document.lib_symbols.insert(
        "Fixture:TwoPin".into(),
        "(kicad_symbol_lib (version 20231120) (generator tokito))".into(),
    );
    document
}

#[tokio::test]
async fn put_and_get_schematic_document() {
    if !tokito::test_support::database_integration_tests_enabled() {
        return;
    }
    tokito::test_support::with_timeout(async {
        let (app, bearer) = tokito::test_support::test_router().await?;

        let create = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/designs")
                    .header("authorization", bearer.as_str())
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"name":"Doc test"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        let design_id = json_body(create).await["id"].as_str().unwrap().to_string();

        let doc = tokito::models::SchematicDocument::empty();

        let put = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/v1/designs/{design_id}/schematic/document"))
                    .header("authorization", bearer.as_str())
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_string(&doc).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(put.status(), StatusCode::OK);

        let get = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/designs/{design_id}/schematic/document"))
                    .header("authorization", bearer.as_str())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(get.status(), StatusCode::OK);
        let loaded = json_body(get).await;
        assert_eq!(
            loaded["schema_version"],
            serde_json::json!(tokito::models::SCHEMATIC_DOCUMENT_SCHEMA_VERSION)
        );
        Ok(())
    })
    .await
    .expect("put_and_get_schematic_document");
}

#[tokio::test]
async fn non_empty_editor_document_round_trips_through_database_and_core() {
    if !tokito::test_support::database_integration_tests_enabled() {
        return;
    }
    tokito::test_support::with_timeout(async {
        let (app, bearer) = tokito::test_support::test_router().await?;
        let create = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/designs")
                    .header("authorization", bearer.as_str())
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"name":"Non-empty round trip"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        let design_id = json_body(create).await["id"].as_str().unwrap().to_string();
        let source = non_empty_multisheet_document();
        let source_core = tokito::models::core_from_v2(&source)?.document;

        let put = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/v1/designs/{design_id}/schematic/document"))
                    .header("authorization", bearer.as_str())
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&source)?))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(put.status(), StatusCode::OK);

        let get = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/designs/{design_id}/schematic/document"))
                    .header("authorization", bearer.as_str())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(get.status(), StatusCode::OK);
        let loaded: SchematicDocument = serde_json::from_value(json_body(get).await)?;
        let loaded_core = tokito::models::core_from_v2(&loaded)?.document;
        assert_eq!(loaded_core, source_core);
        assert_eq!(
            tokito::models::v2_from_core(&loaded_core)?
                .document
                .lib_symbols,
            source.lib_symbols
        );

        let mut rejected = source.clone();
        rejected.schema_version = tokito::models::SCHEMATIC_DOCUMENT_SCHEMA_VERSION + 1;
        let invalid_put = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/v1/designs/{design_id}/schematic/document"))
                    .header("authorization", bearer.as_str())
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&rejected)?))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(invalid_put.status(), StatusCode::BAD_REQUEST);
        let after_rejection = app
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/designs/{design_id}/schematic/document"))
                    .header("authorization", bearer.as_str())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let after_rejection: SchematicDocument =
            serde_json::from_value(json_body(after_rejection).await)?;
        assert_eq!(
            tokito::models::core_from_v2(&after_rejection)?.document,
            source_core,
            "rejected saves must not partially mutate the stored document or graph"
        );
        Ok(())
    })
    .await
    .expect("non_empty_editor_document_round_trips_through_database_and_core");
}

#[tokio::test]
async fn automatic_schema_upgrade_is_backed_up_atomically() {
    if !tokito::test_support::database_integration_tests_enabled() {
        return;
    }
    tokito::test_support::with_timeout(async {
        let pool = tokito::test_support::test_pool().await?;
        let user = tokito::store::account::create_user(
            &pool,
            &format!("schema-backup-{}@tokito.local", Uuid::new_v4()),
            "hash",
            Some("Schema Backup"),
        )
        .await?;
        tokito::store::projects::ensure_default_workspace(&pool).await?;
        let design = tokito::store::designs::create(
            &pool,
            tokito::models::CreateDesign {
                name: "Schema backup".into(),
                description: None,
                project_id: None,
            },
            user.id,
        )
        .await?;
        let mut old = SchematicDocument::empty();
        old.schema_version = 1;
        tokito::store::schematic_document::upsert(&pool, design.id, &old).await?;

        let upgraded = tokito::store::schematic_document::get(&pool, design.id)
            .await?
            .expect("upgraded document");
        assert_eq!(
            upgraded.schema_version,
            tokito::models::SCHEMATIC_DOCUMENT_SCHEMA_VERSION
        );
        let backup: (i32, serde_json::Value) = sqlx::query_as(
            r#"
            SELECT schema_version, document_json
            FROM design_schematic_document_backups
            WHERE design_id = $1
            ORDER BY created_at DESC
            LIMIT 1
            "#,
        )
        .bind(design.id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(backup.0, 1);
        assert_eq!(backup.1["schema_version"], serde_json::json!(1));

        let backup_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM design_schematic_document_backups WHERE design_id = $1",
        )
        .bind(design.id)
        .fetch_one(&pool)
        .await?;
        let _ = tokito::store::schematic_document::get(&pool, design.id).await?;
        let backup_count_after: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM design_schematic_document_backups WHERE design_id = $1",
        )
        .bind(design.id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(backup_count_after, backup_count);
        Ok(())
    })
    .await
    .expect("automatic_schema_upgrade_is_backed_up_atomically");
}
