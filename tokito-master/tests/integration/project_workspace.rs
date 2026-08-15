//! Project workspace paths and export naming (§7).

use tokito::paths;

#[test]
fn project_exports_dir_under_workspace() {
    let ws = paths::project_dir("my_board");
    let exports = paths::project_exports_dir(&ws);
    assert!(exports.starts_with(&ws));
    assert!(exports.ends_with("exports"));
}

#[test]
fn dated_export_filename_includes_timestamp() {
    let name = tokito::services::export_service::dated_filename("My Design", "pdf");
    assert!(name.starts_with("My_Design_"));
    assert!(name.ends_with(".pdf"));
    assert!(name.len() > "My_Design_.pdf".len());
}

#[test]
fn slugify_produces_stable_folder_name() {
    assert_eq!(paths::slugify_name("My Board!"), "my_board");
}

#[tokio::test]
async fn delete_design_cascades_document() {
    if !tokito::test_support::database_integration_tests_enabled() {
        return;
    }
    tokito::test_support::with_timeout(async {
        let pool = tokito::test_support::test_pool().await?;
        let user = tokito::store::account::create_user(
            &pool,
            &format!("delete-design-{}@tokito.local", uuid::Uuid::new_v4()),
            "hash",
            Some("Delete Design"),
        )
        .await?;
        tokito::store::projects::ensure_default_workspace(&pool).await?;
        let design = tokito::store::designs::create(
            &pool,
            tokito::models::CreateDesign {
                name: "Delete me".into(),
                description: None,
                project_id: None,
            },
            user.id,
        )
        .await?;
        let doc = tokito::models::SchematicDocument::empty();
        tokito::store::schematic_document::upsert(&pool, design.id, &doc).await?;

        let deleted = tokito::store::designs::delete(&pool, design.id, user.id).await?;
        assert_eq!(deleted.id, design.id);
        assert!(tokito::store::designs::get(&pool, design.id).await.is_err());
        assert!(tokito::store::schematic_document::get(&pool, design.id)
            .await?
            .is_none());
        Ok(())
    })
    .await
    .expect("delete_design_cascades_document");
}

#[tokio::test]
async fn delete_project_removes_project_designs_first() {
    if !tokito::test_support::database_integration_tests_enabled() {
        return;
    }
    tokito::test_support::with_timeout(async {
        let pool = tokito::test_support::test_pool().await?;
        let user = tokito::store::account::create_user(
            &pool,
            &format!("delete-project-{}@tokito.local", uuid::Uuid::new_v4()),
            "hash",
            Some("Delete Project"),
        )
        .await?;
        let project = tokito::store::projects::create(
            &pool,
            tokito::models::CreateProject {
                name: "Throwaway project".into(),
            },
        )
        .await?;
        for idx in 1..=2 {
            tokito::store::designs::create(
                &pool,
                tokito::models::CreateDesign {
                    name: format!("Design {idx}"),
                    description: None,
                    project_id: Some(project.id),
                },
                user.id,
            )
            .await?;
        }

        let result = tokito::store::projects::delete_with_designs(&pool, project.id).await?;
        assert_eq!(result.project.id, project.id);
        assert_eq!(result.design_count, 2);
        assert!(tokito::store::projects::get(&pool, project.id)
            .await
            .is_err());
        let rows = tokito::store::designs::list_for_project(&pool, project.id, user.id, 10).await?;
        assert!(rows.is_empty());
        let _ = std::fs::remove_dir_all(&project.workspace_path);
        Ok(())
    })
    .await
    .expect("delete_project_removes_project_designs_first");
}
