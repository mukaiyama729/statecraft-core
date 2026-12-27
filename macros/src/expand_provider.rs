use proc_macro::TokenStream;

use crate::{
    ast::ParsedFn,
    attrs::FnProviderAttr,
    token_utils::{
        extract_emitter_types_from_param, extract_generic_args_of, extract_result_types,
        to_screaming_snake_case, tokens_to_string,
    },
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SyncProviderKind {
    Functional,
    State,
}

pub(crate) fn expand_sync_provider(
    attr: TokenStream,
    item: TokenStream,
    kind: SyncProviderKind,
) -> Result<TokenStream, String> {
    let opts = FnProviderAttr::parse(attr)?;
    let parsed = ParsedFn::parse(item)?;
    if parsed.is_async {
        return Err("use `#[future_provider]` or `#[stream_provider]` for `async fn`".into());
    }

    if parsed.params.len() > 1 {
        return Err(format!(
            "`{}` must take either 0 parameters or 1 `&mut Ref` parameter",
            parsed.name
        ));
    }

    let static_name = opts
        .custom_name
        .clone()
        .unwrap_or_else(|| to_screaming_snake_case(&parsed.name));
    let wrapper_fn = format!("__statecraft_factory_{}", parsed.name);
    let call_expr = if parsed.params.is_empty() {
        format!("let _ = __ref; {}()", parsed.name)
    } else {
        format!("{}(__ref)", parsed.name)
    };

    let provider_type_path = match kind {
        SyncProviderKind::Functional => "::statecraft_core::provider::Provider",
        SyncProviderKind::State => "::statecraft_core::provider::StateProvider",
    };

    let code = format!(
        r#"
        #[allow(dead_code)]
        {original_item}

        #[doc(hidden)]
        fn {wrapper_fn}(__ref: &mut ::statecraft_core::reference::Ref<'_>) -> {ret_type} {{
            {call_expr}
        }}

        {docs}
        {vis_prefix}static {static_name}: {provider_type_path}<{ret_type}> =
            {provider_type_path}::new("{fn_name}", {wrapper_fn}){auto_dispose_chain};
        "#,
        original_item = parsed.original_item,
        wrapper_fn = wrapper_fn,
        ret_type = parsed.ret_type,
        call_expr = call_expr,
        docs = parsed.docs_joined(),
        vis_prefix = parsed.vis_prefix(),
        static_name = static_name,
        provider_type_path = provider_type_path,
        fn_name = parsed.name,
        auto_dispose_chain = opts.auto_dispose_chain(),
    );

    code.parse()
        .map_err(|e| format!("failed to parse generated provider tokens: {e}"))
}

pub(crate) fn expand_future_provider(
    attr: TokenStream,
    item: TokenStream,
) -> Result<TokenStream, String> {
    let opts = FnProviderAttr::parse(attr)?;
    let parsed = ParsedFn::parse(item)?;
    let static_name = opts
        .custom_name
        .clone()
        .unwrap_or_else(|| to_screaming_snake_case(&parsed.name));
    let wrapper_fn = format!("__statecraft_future_factory_{}", parsed.name);

    let (data_ty, err_ty, factory_body) = resolve_future_signature(&parsed)?;

    let code = format!(
        r#"
        #[allow(dead_code)]
        {original_item}

        #[doc(hidden)]
        fn {wrapper_fn}(
            __ref: &mut ::statecraft_core::reference::Ref<'_>,
        ) -> ::statecraft_core::async_support::BoxFuture<::core::result::Result<{data_ty}, {err_ty}>> {{
            {factory_body}
        }}

        {docs}
        {vis_prefix}static {static_name}: ::statecraft_core::provider::FutureProvider<{data_ty}, {err_ty}> =
            ::statecraft_core::provider::FutureProvider::new("{fn_name}", {wrapper_fn}){auto_dispose_chain};
        "#,
        original_item = parsed.original_item,
        wrapper_fn = wrapper_fn,
        data_ty = data_ty,
        err_ty = err_ty,
        factory_body = factory_body,
        docs = parsed.docs_joined(),
        vis_prefix = parsed.vis_prefix(),
        static_name = static_name,
        fn_name = parsed.name,
        auto_dispose_chain = opts.auto_dispose_chain(),
    );

    code.parse()
        .map_err(|e| format!("failed to parse generated future_provider tokens: {e}"))
}

fn resolve_future_signature(parsed: &ParsedFn) -> Result<(String, String, String), String> {
    if parsed.is_async {
        if !parsed.params.is_empty() {
            return Err(
                "`async fn` in #[future_provider] must take 0 arguments; to watch dependencies, use `fn name(ref_: &mut Ref) -> BoxFuture<Result<T, E>>`"
                    .into(),
            );
        }
        return Ok(match extract_result_types(&parsed.ret_tokens) {
            Some((ok_t, err_t)) => (
                ok_t,
                err_t,
                format!(
                    "let _ = __ref; ::statecraft_core::async_support::__box_pin({}())",
                    parsed.name
                ),
            ),
            None => (
                parsed.ret_type.clone(),
                "::core::convert::Infallible".to_string(),
                format!(
                    "let _ = __ref; ::statecraft_core::async_support::__box_pin(async move {{ ::core::result::Result::Ok({}().await) }})",
                    parsed.name
                ),
            ),
        });
    }

    if parsed.params.len() > 1 {
        return Err(
            "#[future_provider] fn must take `()` or `(ref_: &mut Ref)` and return `BoxFuture<Result<T, E>>`"
                .into(),
        );
    }

    let inner = extract_generic_args_of(&parsed.ret_tokens, "BoxFuture").ok_or(
        "synchronous #[future_provider] fn must return `BoxFuture<Result<T, E>>` or `BoxFuture<T>`",
    )?;
    if inner.len() != 1 {
        return Err("`BoxFuture` expects 1 generic argument".into());
    }

    let call = if parsed.params.is_empty() {
        format!("let _ = __ref; {}()", parsed.name)
    } else {
        format!("{}(__ref)", parsed.name)
    };

    Ok(match extract_result_types(&inner[0]) {
        Some((ok_t, err_t)) => (ok_t, err_t, call),
        None => (
            tokens_to_string(&inner[0]),
            "::core::convert::Infallible".to_string(),
            format!(
                "let __fut = {{ {call} }}; ::statecraft_core::async_support::__box_pin(async move {{ ::core::result::Result::Ok(__fut.await) }})"
            ),
        ),
    })
}

pub(crate) fn expand_stream_provider(
    attr: TokenStream,
    item: TokenStream,
) -> Result<TokenStream, String> {
    let opts = FnProviderAttr::parse(attr)?;
    let parsed = ParsedFn::parse(item)?;
    let static_name = opts
        .custom_name
        .clone()
        .unwrap_or_else(|| to_screaming_snake_case(&parsed.name));
    let wrapper_fn = format!("__statecraft_stream_factory_{}", parsed.name);

    let docs = parsed.docs_joined();
    let vis_prefix = parsed.vis_prefix();
    let auto_dispose_chain = opts.auto_dispose_chain();

    let code = if parsed.is_async {
        if parsed.params.len() != 1 {
            return Err(
                "`async fn` in #[stream_provider] must take `(emitter: StreamEmitter<T[, E]>)`"
                    .into(),
            );
        }
        let (data_ty, err_ty) = extract_emitter_types_from_param(&parsed.params[0])?;
        render_emitter_stream_provider(
            &parsed.original_item,
            &wrapper_fn,
            &parsed.name,
            &static_name,
            &data_ty,
            &err_ty,
            &format!(
                "let _ = __ref; ::statecraft_core::async_support::__box_pin({}(__emitter))",
                parsed.name
            ),
            &docs,
            &vis_prefix,
            auto_dispose_chain,
        )
    } else if parsed.params.len() == 2 {
        let (data_ty, err_ty) = extract_emitter_types_from_param(&parsed.params[1])?;
        render_emitter_stream_provider(
            &parsed.original_item,
            &wrapper_fn,
            &parsed.name,
            &static_name,
            &data_ty,
            &err_ty,
            &format!("{}(__ref, __emitter)", parsed.name),
            &docs,
            &vis_prefix,
            auto_dispose_chain,
        )
    } else if parsed.params.len() <= 1 {
        let inner = extract_generic_args_of(&parsed.ret_tokens, "BoxStream").ok_or(
            "synchronous 1-arg #[stream_provider] fn must return `BoxStream<Result<T, E>>`",
        )?;
        if inner.len() != 1 {
            return Err("`BoxStream` expects 1 generic argument `Result<T, E>`".into());
        }
        let (data_ty, err_ty) = extract_result_types(&inner[0])
            .ok_or("`BoxStream` item in #[stream_provider] must be `Result<T, E>`")?;
        let call = if parsed.params.is_empty() {
            format!("let _ = __ref; {}()", parsed.name)
        } else {
            format!("{}(__ref)", parsed.name)
        };
        format!(
            r#"
            #[allow(dead_code)]
            {original_item}

            #[doc(hidden)]
            fn {wrapper_fn}(
                __ref: &mut ::statecraft_core::reference::Ref<'_>,
            ) -> ::statecraft_core::async_support::BoxStream<::core::result::Result<{data_ty}, {err_ty}>> {{
                {call}
            }}

            {docs}
            {vis_prefix}static {static_name}: ::statecraft_core::provider::StreamProvider<{data_ty}, {err_ty}> =
                ::statecraft_core::provider::StreamProvider::new("{fn_name}", {wrapper_fn}){auto_dispose_chain};
            "#,
            original_item = parsed.original_item,
            fn_name = parsed.name,
        )
    } else {
        return Err("unsupported parameter signature for #[stream_provider]".into());
    };

    code.parse()
        .map_err(|e| format!("failed to parse generated stream_provider tokens: {e}"))
}

#[allow(clippy::too_many_arguments)]
fn render_emitter_stream_provider(
    original_item: &str,
    wrapper_fn: &str,
    fn_name: &str,
    static_name: &str,
    data_ty: &str,
    err_ty: &str,
    body: &str,
    docs: &str,
    vis_prefix: &str,
    auto_dispose_chain: &str,
) -> String {
    format!(
        r#"
        #[allow(dead_code)]
        {original_item}

        #[doc(hidden)]
        fn {wrapper_fn}(
            __ref: &mut ::statecraft_core::reference::Ref<'_>,
            __emitter: ::statecraft_core::async_support::StreamEmitter<{data_ty}, {err_ty}>,
        ) -> ::statecraft_core::async_support::BoxFuture<()> {{
            {body}
        }}

        {docs}
        {vis_prefix}static {static_name}: ::statecraft_core::provider::StreamProvider<{data_ty}, {err_ty}> =
            ::statecraft_core::provider::StreamProvider::from_emitter("{fn_name}", {wrapper_fn}){auto_dispose_chain};
        "#
    )
}
