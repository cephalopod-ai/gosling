use gosling_providers::api_client::{ApiClient, AuthMethod};
use gosling_providers::base::Provider;
use gosling_providers::model::{ModelConfig, DEFAULT_CONTEXT_LIMIT};
use gosling_providers::openai::{OpenAiProvider, OpenAiProviderBuilder};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn provider(server: &MockServer, catalog: &str) -> OpenAiProvider {
    OpenAiProviderBuilder::new(
        ApiClient::new_with_tls(server.uri(), AuthMethod::NoAuth, None).unwrap(),
    )
    .base_path("v1/chat/completions".to_string())
    .canonical_provider_id(Some(catalog.to_string()))
    .custom_models(Some(vec!["static-fallback".to_string()]))
    .dynamic_models(Some(true))
    .build()
}

#[tokio::test]
async fn together_catalog_shapes_keep_muse_and_exclude_other_modalities() -> anyhow::Result<()> {
    let promo = "meta-models/Muse-Spark-Open-816B-A42B-promo";
    let spark = "meta-models/Muse-Spark-Open-816B-A42B";
    let glimmer = "meta-models/Muse-Glimmer-30B";
    let llama = "meta-llama/Llama-3.3-70B-Instruct-Turbo";
    let records = json!([
        {"id": promo, "type": "chat", "context_length": 1048576},
        {"id": spark, "type": "chat"},
        {"id": glimmer, "type": "chat"},
        {"id": llama, "type": "chat"},
        {"id": "Muse-image", "type": "image"},
        {"id": "Muse-vector", "type": "embedding"},
        {"id": "Muse-voice", "type": "audio"},
        {"id": "Muse-score", "type": "rerank"}
    ]);
    for payload in [records.clone(), json!({"data": records})] {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_json(payload))
            .expect(2)
            .mount(&server)
            .await;
        let provider = provider(&server, "togetherai");
        let mut expected = vec![
            promo.to_string(),
            spark.to_string(),
            glimmer.to_string(),
            llama.to_string(),
        ];
        expected.sort();
        assert_eq!(provider.fetch_supported_models().await?, expected);
        let mut recommended = provider.fetch_recommended_models(false).await?;
        recommended.sort();
        assert_eq!(recommended, expected);
    }
    Ok(())
}

#[tokio::test]
async fn empty_together_array_is_not_replaced_with_static_models() -> anyhow::Result<()> {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .expect(1)
        .mount(&server)
        .await;
    assert!(provider(&server, "togetherai")
        .fetch_supported_models()
        .await?
        .is_empty());
    Ok(())
}

#[tokio::test]
async fn openai_envelope_and_untyped_together_entries_are_preserved() -> anyhow::Result<()> {
    for catalog in ["openai", "togetherai"] {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": [{"id": "muse-spark-1.3"}, {"id": "gpt-4o"}]
            })))
            .expect(1)
            .mount(&server)
            .await;
        assert_eq!(
            provider(&server, catalog).fetch_supported_models().await?,
            vec!["gpt-4o", "muse-spark-1.3"]
        );
    }
    Ok(())
}

#[tokio::test]
async fn discovered_context_limits_reach_model_info_and_runtime() -> anyhow::Result<()> {
    let spark = "meta-models/Muse-Spark-Open-816B-A42B-promo";
    for payload in [
        json!([{ "id": spark, "context_length": 1048576 }]),
        json!({"data": [{ "id": spark, "context_length": 1048576 }]}),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_json(payload))
            .expect(1)
            .mount(&server)
            .await;
        let provider = provider(&server, "togetherai");
        let models = provider.fetch_supported_model_info().await?;
        assert_eq!(models[0].context_limit, 1_048_576);
        assert_eq!(
            provider.get_context_limit(&ModelConfig::new(spark)).await?,
            1_048_576
        );
        assert_eq!(
            provider
                .get_context_limit(&ModelConfig::new(spark).with_context_limit(Some(64_000)))
                .await?,
            64_000
        );
    }
    Ok(())
}

#[tokio::test]
async fn unknown_or_invalid_context_metadata_stays_unknown() -> anyhow::Result<()> {
    for metadata in [
        json!({}),
        json!({"context_length": 0}),
        json!({"context_length": -1}),
        json!({"context_length": "1048576"}),
    ] {
        let server = MockServer::start().await;
        let mut record = json!({"id": "unknown-context-model"});
        record
            .as_object_mut()
            .unwrap()
            .extend(metadata.as_object().unwrap().clone());
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([record])))
            .expect(1)
            .mount(&server)
            .await;
        let provider = provider(&server, "togetherai");
        let models = provider.fetch_supported_model_info().await?;
        assert_eq!(models[0].context_limit, 0);
        assert_eq!(
            provider
                .get_context_limit(&ModelConfig::new("unknown-context-model"))
                .await?,
            DEFAULT_CONTEXT_LIMIT
        );
    }
    Ok(())
}

#[tokio::test]
async fn runtime_probe_reads_together_context_without_prior_discovery() -> anyhow::Result<()> {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": "unknown-spark-model", "context_length": 1048576}
        ])))
        .expect(1)
        .mount(&server)
        .await;
    assert_eq!(
        provider(&server, "togetherai")
            .get_context_limit(&ModelConfig::new("unknown-spark-model"))
            .await?,
        1_048_576
    );
    Ok(())
}

#[tokio::test]
async fn route_metadata_precedes_catalog_defaults_but_not_explicit_limits() -> anyhow::Result<()> {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{"id":"gpt-4o", "meta":{"n_ctx":0}, "context_length":-1,
                "context_window":32768, "max_model_len":1048576}]
        })))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, "openai");
    let canonical = ModelConfig::new("gpt-4o").with_canonical_limits("openai");
    let explicit = canonical
        .clone()
        .with_context_limit(canonical.context_limit);
    assert_eq!(provider.get_context_limit(&explicit).await?, 128000);
    assert!(server.received_requests().await.unwrap().is_empty());
    let restored = serde_json::from_value(serde_json::to_value(&canonical)?)?;
    let recommended = provider.fetch_recommended_model_info(false).await?;
    assert_eq!(recommended[0].context_limit, 32768);
    assert_eq!(provider.get_context_limit(&restored).await?, 32768);
    assert_eq!(provider.get_context_limit(&explicit).await?, 128000);
    Ok(())
}

#[tokio::test]
async fn compatible_model_probes_are_route_scoped_and_coalesced() -> anyhow::Result<()> {
    use gosling_providers::openai_compatible::OpenAiCompatibleProvider;
    use wiremock::matchers::header;

    let server = MockServer::start().await;
    for (token, limit) in [("alpha", 20000000), ("beta", 64000)] {
        Mock::given(method("GET"))
            .and(path("/tenant/v1/models"))
            .and(header("authorization", format!("Bearer {token}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id":"gpt-4o", "context_length": 0, "context_window":"invalid","max_model_len":limit}
            ])))
            .expect(1)
            .mount(&server).await;
        let client = ApiClient::new_with_tls(
            format!("{}/tenant/v1", server.uri()),
            AuthMethod::BearerToken(token.to_string()),
            None,
        )?;
        let provider = OpenAiCompatibleProvider::new("openai".into(), client, String::new());
        let model = ModelConfig::new("gpt-4o").with_canonical_limits("openai");
        let (one, two) = tokio::join!(
            provider.get_context_limit(&model),
            provider.get_context_limit(&model)
        );
        assert_eq!(one?, limit);
        assert_eq!(two?, limit);
    }
    Ok(())
}

#[tokio::test]
async fn model_probes_never_change_the_credential_origin_or_accept_other_gateway_ids(
) -> anyhow::Result<()> {
    let server = MockServer::start().await;
    let other = MockServer::start().await;
    let provider = OpenAiProviderBuilder::new(ApiClient::new_with_tls(
        server.uri(),
        AuthMethod::BearerToken("fixture".into()),
        None,
    )?)
    .base_path(format!("{}/v1/chat/completions", other.uri()))
    .build();
    assert!(provider.fetch_supported_models().await.is_err());
    assert!(other.received_requests().await.unwrap().is_empty());
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id":"different-model", "context_window":5000, "max_model_len":10000}
        ])))
        .expect(1)
        .mount(&server)
        .await;
    let provider = OpenAiProvider::new(ApiClient::new_with_tls(
        server.uri(),
        AuthMethod::NoAuth,
        None,
    )?);
    let model = ModelConfig::new("unknown");
    assert_eq!(
        provider.get_context_limit(&model).await?,
        DEFAULT_CONTEXT_LIMIT
    );
    Ok(())
}
