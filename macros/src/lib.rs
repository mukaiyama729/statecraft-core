extern crate proc_macro;

use proc_macro::{Delimiter, Group, Ident, Punct, Spacing, Span, TokenStream, TokenTree};

/// Defines a static derived [`Provider`](statecraft_core::Provider) from a plain function.
#[proc_macro_attribute]
pub fn provider(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand_fn_provider(attr, item, SyncProviderKind::Functional)
        .unwrap_or_else(|err| compile_error(&err))
}

/// Defines a static mutable [`StateProvider`](statecraft_core::StateProvider) from an initializer function.
#[proc_macro_attribute]
pub fn state_provider(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand_fn_provider(attr, item, SyncProviderKind::State)
        .unwrap_or_else(|err| compile_error(&err))
}

/// Defines a static [`FutureProvider`](statecraft_core::FutureProvider) whose state is `AsyncValue<T, E>`.
///
/// Supports either:
/// - `async fn foo() -> Result<T, E>` (or infallible `async fn foo() -> T`)
/// - `fn foo(ref_: &mut Ref) -> BoxFuture<Result<T, E>>` (when watching dependencies via `ref_`)
#[proc_macro_attribute]
pub fn future_provider(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand_future_provider(attr, item).unwrap_or_else(|err| compile_error(&err))
}

/// Defines a static [`StreamProvider`](statecraft_core::StreamProvider) whose state is `AsyncValue<T, E>`.
///
/// Supports:
/// - `async fn foo(emitter: StreamEmitter<T, E>)` (or `StreamEmitter<T>` with default `&'static str` error)
/// - `fn foo(ref_: &mut Ref, emitter: StreamEmitter<T, E>) -> BoxFuture<()>`
/// - `fn foo(ref_: &mut Ref) -> BoxStream<Result<T, E>>`
#[proc_macro_attribute]
pub fn stream_provider(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand_stream_provider(attr, item).unwrap_or_else(|err| compile_error(&err))
}

/// Implements [`Notifier`](statecraft_core::Notifier) and generates a typed handle struct.
#[proc_macro_attribute]
pub fn notifier(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand_any_notifier(attr, item, NotifierMacroKind::Sync)
        .unwrap_or_else(|err| compile_error(&err))
}

/// Implements [`AsyncNotifier`](statecraft_core::AsyncNotifier) and generates a typed handle struct.
///
/// `build` may be written as:
/// - `async fn build(&self) -> Result<T, E>` (or infallible `async fn build(&self) -> T`)
/// - `fn build(&self, ref_: &mut Ref) -> BoxFuture<Result<T, E>>`
#[proc_macro_attribute]
pub fn async_notifier(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand_any_notifier(attr, item, NotifierMacroKind::Async)
        .unwrap_or_else(|err| compile_error(&err))
}

/// Implements [`StreamNotifier`](statecraft_core::StreamNotifier) (Async Stream Notifier)
/// and generates a typed handle struct.
///
/// `build` may be written as:
/// - `async fn build(&self, emitter: StreamEmitter<T, E>)` (or `StreamEmitter<T>`)
/// - `fn build(&self, ref_: &mut Ref, emitter: StreamEmitter<T, E>) -> BoxFuture<()>`
/// - `fn build(&self, ref_: &mut Ref) -> BoxStream<Result<T, E>>`
#[proc_macro_attribute]
pub fn stream_notifier(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand_any_notifier(attr, item, NotifierMacroKind::Stream)
        .unwrap_or_else(|err| compile_error(&err))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SyncProviderKind {
    Functional,
    State,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NotifierMacroKind {
    Sync,
    Async,
    Stream,
}

struct FnProviderAttr {
    auto_dispose: bool,
    custom_name: Option<String>,
}

fn parse_fn_provider_attr(attr: TokenStream) -> Result<FnProviderAttr, String> {
    let mut result = FnProviderAttr {
        auto_dispose: false,
        custom_name: None,
    };

    for entry in split_top_level_commas(attr) {
        if entry.is_empty() {
            continue;
        }
        if entry.len() == 1 && is_ident(&entry[0], "auto_dispose") {
            result.auto_dispose = true;
            continue;
        }
        if entry.len() == 3
            && is_ident(&entry[0], "name")
            && is_punct(&entry[1], '=')
            && let TokenTree::Ident(val) = &entry[2]
        {
            result.custom_name = Some(val.to_string());
            continue;
        }
        return Err(
            "unsupported attribute argument; expected `auto_dispose` or `name = IDENT`".into(),
        );
    }

    Ok(result)
}

struct ParsedFn {
    doc_attrs: Vec<String>,
    vis: String,
    is_async: bool,
    name: String,
    params: Vec<Vec<TokenTree>>,
    ret_tokens: Vec<TokenTree>,
    ret_type: String,
    original_item: String,
}

fn parse_fn_item(item: TokenStream) -> Result<ParsedFn, String> {
    let tokens: Vec<TokenTree> = item.clone().into_iter().collect();
    let mut idx = 0;
    let mut doc_attrs = Vec::new();

    while idx < tokens.len() && is_punct(&tokens[idx], '#') {
        if idx + 1 >= tokens.len() {
            return Err("incomplete attribute on function".into());
        }
        let attr_str = format!("#{}", tokens[idx + 1]);
        if attr_str.starts_with("#[doc") {
            doc_attrs.push(attr_str);
        }
        idx += 2;
    }

    let mut vis_parts = Vec::new();
    if idx < tokens.len() && is_ident(&tokens[idx], "pub") {
        vis_parts.push("pub".to_string());
        idx += 1;
        if idx < tokens.len()
            && let TokenTree::Group(g) = &tokens[idx]
            && g.delimiter() == Delimiter::Parenthesis
        {
            vis_parts.push(g.to_string());
            idx += 1;
        }
    }
    let vis = vis_parts.join("");

    if idx < tokens.len() && is_ident(&tokens[idx], "const") {
        idx += 1;
    }

    let mut is_async = false;
    if idx < tokens.len() && is_ident(&tokens[idx], "async") {
        is_async = true;
        idx += 1;
    }

    if idx >= tokens.len() || !is_ident(&tokens[idx], "fn") {
        return Err("expected `fn` or `async fn` item".into());
    }
    idx += 1;

    let Some(TokenTree::Ident(fn_ident)) = tokens.get(idx) else {
        return Err("expected function name identifier".into());
    };
    let name = fn_ident.to_string();
    idx += 1;

    if idx < tokens.len() && is_punct(&tokens[idx], '<') {
        skip_angle_brackets(&tokens, &mut idx)?;
    }

    let Some(TokenTree::Group(param_group)) = tokens.get(idx) else {
        return Err("expected function parameter list `(...)`".into());
    };
    if param_group.delimiter() != Delimiter::Parenthesis {
        return Err("expected `(...)` parameter list".into());
    }
    let params: Vec<Vec<TokenTree>> = split_top_level_commas(param_group.stream())
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect();
    idx += 1;

    if idx >= tokens.len() {
        return Err("expected function body `{ ... }`".into());
    }

    let body_idx = tokens.len() - 1;
    let TokenTree::Group(body_group) = &tokens[body_idx] else {
        return Err("expected function body `{ ... }` at end of item".into());
    };
    if body_group.delimiter() != Delimiter::Brace {
        return Err("expected `{ ... }` function body".into());
    }

    let raw_ret = &tokens[idx..body_idx];
    let (ret_tokens, ret_type) = if raw_ret.is_empty() {
        (Vec::new(), "()".to_string())
    } else if raw_ret.len() >= 2 && is_punct(&raw_ret[0], '-') && is_punct(&raw_ret[1], '>') {
        let slice = raw_ret[2..].to_vec();
        let s = tokens_to_string(&slice);
        (slice, s)
    } else {
        return Err("expected `-> ReturnType` before function body".into());
    };

    Ok(ParsedFn {
        doc_attrs,
        vis,
        is_async,
        name,
        params,
        ret_tokens,
        ret_type,
        original_item: item.to_string(),
    })
}

fn expand_fn_provider(
    attr: TokenStream,
    item: TokenStream,
    kind: SyncProviderKind,
) -> Result<TokenStream, String> {
    let opts = parse_fn_provider_attr(attr)?;
    let parsed = parse_fn_item(item)?;
    if parsed.is_async {
        return Err("use `#[future_provider]` or `#[stream_provider]` for `async fn`".into());
    }

    let static_name = opts
        .custom_name
        .unwrap_or_else(|| to_screaming_snake_case(&parsed.name));
    let arg_count = parsed.params.len();

    if arg_count > 1 {
        return Err(format!(
            "`{}` must take either 0 parameters or 1 `&mut Ref` parameter",
            parsed.name
        ));
    }

    let wrapper_fn = format!("__statecraft_factory_{}", parsed.name);
    let call_expr = if arg_count == 0 {
        format!("let _ = __ref; {}()", parsed.name)
    } else {
        format!("{}(__ref)", parsed.name)
    };

    let provider_type_path = match kind {
        SyncProviderKind::Functional => "::statecraft_core::provider::Provider",
        SyncProviderKind::State => "::statecraft_core::provider::StateProvider",
    };

    let auto_dispose_chain = if opts.auto_dispose {
        ".auto_dispose()"
    } else {
        ""
    };

    let docs = parsed.doc_attrs.join("\n");
    let vis_prefix = if parsed.vis.is_empty() {
        String::new()
    } else {
        format!("{} ", parsed.vis)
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
        docs = docs,
        vis_prefix = vis_prefix,
        static_name = static_name,
        provider_type_path = provider_type_path,
        fn_name = parsed.name,
        auto_dispose_chain = auto_dispose_chain,
    );

    code.parse()
        .map_err(|e| format!("failed to parse generated provider tokens: {e}"))
}

fn expand_future_provider(attr: TokenStream, item: TokenStream) -> Result<TokenStream, String> {
    let opts = parse_fn_provider_attr(attr)?;
    let parsed = parse_fn_item(item)?;
    let static_name = opts
        .custom_name
        .unwrap_or_else(|| to_screaming_snake_case(&parsed.name));
    let wrapper_fn = format!("__statecraft_future_factory_{}", parsed.name);

    let (data_ty, err_ty, factory_body) = if parsed.is_async {
        if !parsed.params.is_empty() {
            return Err(
                "`async fn` in #[future_provider] must take 0 arguments; to watch dependencies, use `fn name(ref_: &mut Ref) -> BoxFuture<Result<T, E>>`"
                    .into(),
            );
        }
        match extract_result_types(&parsed.ret_tokens) {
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
        }
    } else {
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
        match extract_result_types(&inner[0]) {
            Some((ok_t, err_t)) => (ok_t, err_t, call),
            None => {
                let ok_t = tokens_to_string(&inner[0]);
                (
                    ok_t,
                    "::core::convert::Infallible".to_string(),
                    format!(
                        "let __fut = {{ {call} }}; ::statecraft_core::async_support::__box_pin(async move {{ ::core::result::Result::Ok(__fut.await) }})"
                    ),
                )
            }
        }
    };

    let auto_dispose_chain = if opts.auto_dispose {
        ".auto_dispose()"
    } else {
        ""
    };
    let docs = parsed.doc_attrs.join("\n");
    let vis_prefix = if parsed.vis.is_empty() {
        String::new()
    } else {
        format!("{} ", parsed.vis)
    };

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
        docs = docs,
        vis_prefix = vis_prefix,
        static_name = static_name,
        fn_name = parsed.name,
        auto_dispose_chain = auto_dispose_chain,
    );

    code.parse()
        .map_err(|e| format!("failed to parse generated future_provider tokens: {e}"))
}

fn expand_stream_provider(attr: TokenStream, item: TokenStream) -> Result<TokenStream, String> {
    let opts = parse_fn_provider_attr(attr)?;
    let parsed = parse_fn_item(item)?;
    let static_name = opts
        .custom_name
        .unwrap_or_else(|| to_screaming_snake_case(&parsed.name));
    let wrapper_fn = format!("__statecraft_stream_factory_{}", parsed.name);

    let auto_dispose_chain = if opts.auto_dispose {
        ".auto_dispose()"
    } else {
        ""
    };
    let docs = parsed.doc_attrs.join("\n");
    let vis_prefix = if parsed.vis.is_empty() {
        String::new()
    } else {
        format!("{} ", parsed.vis)
    };

    let code = if parsed.is_async {
        if parsed.params.len() != 1 {
            return Err(
                "`async fn` in #[stream_provider] must take `(emitter: StreamEmitter<T[, E]>)`"
                    .into(),
            );
        }
        let (data_ty, err_ty) = extract_emitter_types_from_param(&parsed.params[0])?;
        format!(
            r#"
            #[allow(dead_code)]
            {original_item}

            #[doc(hidden)]
            fn {wrapper_fn}(
                __ref: &mut ::statecraft_core::reference::Ref<'_>,
                __emitter: ::statecraft_core::async_support::StreamEmitter<{data_ty}, {err_ty}>,
            ) -> ::statecraft_core::async_support::BoxFuture<()> {{
                let _ = __ref;
                ::statecraft_core::async_support::__box_pin({fn_name}(__emitter))
            }}

            {docs}
            {vis_prefix}static {static_name}: ::statecraft_core::provider::StreamProvider<{data_ty}, {err_ty}> =
                ::statecraft_core::provider::StreamProvider::from_emitter("{fn_name}", {wrapper_fn}){auto_dispose_chain};
            "#,
            original_item = parsed.original_item,
            wrapper_fn = wrapper_fn,
            data_ty = data_ty,
            err_ty = err_ty,
            fn_name = parsed.name,
            docs = docs,
            vis_prefix = vis_prefix,
            static_name = static_name,
            auto_dispose_chain = auto_dispose_chain,
        )
    } else if parsed.params.len() == 2 {
        // `(ref_: &mut Ref, emitter: StreamEmitter<T[, E]>) -> BoxFuture<()>`
        let (data_ty, err_ty) = extract_emitter_types_from_param(&parsed.params[1])?;
        format!(
            r#"
            #[allow(dead_code)]
            {original_item}

            #[doc(hidden)]
            fn {wrapper_fn}(
                __ref: &mut ::statecraft_core::reference::Ref<'_>,
                __emitter: ::statecraft_core::async_support::StreamEmitter<{data_ty}, {err_ty}>,
            ) -> ::statecraft_core::async_support::BoxFuture<()> {{
                {fn_name}(__ref, __emitter)
            }}

            {docs}
            {vis_prefix}static {static_name}: ::statecraft_core::provider::StreamProvider<{data_ty}, {err_ty}> =
                ::statecraft_core::provider::StreamProvider::from_emitter("{fn_name}", {wrapper_fn}){auto_dispose_chain};
            "#,
            original_item = parsed.original_item,
            wrapper_fn = wrapper_fn,
            data_ty = data_ty,
            err_ty = err_ty,
            fn_name = parsed.name,
            docs = docs,
            vis_prefix = vis_prefix,
            static_name = static_name,
            auto_dispose_chain = auto_dispose_chain,
        )
    } else if parsed.params.len() <= 1 {
        // `([ref_: &mut Ref]) -> BoxStream<Result<T, E>>`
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
            wrapper_fn = wrapper_fn,
            data_ty = data_ty,
            err_ty = err_ty,
            call = call,
            fn_name = parsed.name,
            docs = docs,
            vis_prefix = vis_prefix,
            static_name = static_name,
            auto_dispose_chain = auto_dispose_chain,
        )
    } else {
        return Err("unsupported parameter signature for #[stream_provider]".into());
    };

    code.parse()
        .map_err(|e| format!("failed to parse generated stream_provider tokens: {e}"))
}

struct NotifierAttr {
    provider_name: Option<String>,
    auto_dispose: bool,
    init_expr: Option<String>,
}

fn parse_notifier_attr(attr: TokenStream) -> Result<NotifierAttr, String> {
    let mut result = NotifierAttr {
        provider_name: None,
        auto_dispose: false,
        init_expr: None,
    };

    for entry in split_top_level_commas(attr) {
        if entry.is_empty() {
            continue;
        }
        if entry.len() == 1 && is_ident(&entry[0], "auto_dispose") {
            result.auto_dispose = true;
            continue;
        }
        if entry.len() == 1 && is_ident(&entry[0], "provider") {
            result.provider_name = Some(String::new());
            continue;
        }
        if entry.len() == 3
            && is_ident(&entry[0], "provider")
            && is_punct(&entry[1], '=')
            && let TokenTree::Ident(name_id) = &entry[2]
        {
            result.provider_name = Some(name_id.to_string());
            continue;
        }
        if entry.len() >= 3 && is_ident(&entry[0], "init") && is_punct(&entry[1], '=') {
            result.init_expr = Some(tokens_to_string(&entry[2..]));
            continue;
        }
        return Err(
            "unsupported notifier attribute; expected `provider [= NAME]`, `init = EXPR`, or `auto_dispose`"
                .into(),
        );
    }

    Ok(result)
}

struct ForwardMethod {
    vis: String,
    name: String,
    extra_params_decl: String,
    extra_args_call: String,
    ret_clause: String,
}

fn expand_any_notifier(
    attr: TokenStream,
    item: TokenStream,
    kind: NotifierMacroKind,
) -> Result<TokenStream, String> {
    let opts = parse_notifier_attr(attr)?;
    let original_impl = item.to_string();
    let tokens: Vec<TokenTree> = item.into_iter().collect();

    let mut idx = 0;
    while idx < tokens.len() && is_punct(&tokens[idx], '#') {
        idx += 2;
    }

    if idx >= tokens.len() || !is_ident(&tokens[idx], "impl") {
        return Err("notifier macro must be applied to an `impl Type { ... }` block".into());
    }
    idx += 1;

    if idx < tokens.len() && is_punct(&tokens[idx], '<') {
        return Err("notifier macro does not support generic `impl<...>` blocks".into());
    }

    let body_idx = tokens.len().checked_sub(1).ok_or("empty impl block")?;
    let TokenTree::Group(body_group) = &tokens[body_idx] else {
        return Err("expected `{ ... }` body in `impl` block".into());
    };
    if body_group.delimiter() != Delimiter::Brace {
        return Err("expected `{ ... }` body in `impl` block".into());
    }

    let type_tokens = &tokens[idx..body_idx];
    if type_tokens.is_empty() || type_tokens.iter().any(|t| is_ident(t, "for")) {
        return Err("notifier macro must be placed on an inherent `impl MyType { ... }`".into());
    }

    let type_path = tokens_to_string(type_tokens);
    let base_ident = type_tokens
        .iter()
        .rev()
        .find_map(|t| match t {
            TokenTree::Ident(id) => Some(id.to_string()),
            _ => None,
        })
        .ok_or("could not determine notifier type identifier")?;

    let handle_ident = format!("{base_ident}Handle");
    let ctx_ident = match kind {
        NotifierMacroKind::Sync => "NotifierContext",
        NotifierMacroKind::Async => "AsyncNotifierContext",
        NotifierMacroKind::Stream => "StreamNotifierContext",
    };

    let body_tokens: Vec<TokenTree> = body_group.stream().into_iter().collect();
    let mut m_idx = 0;
    let mut forwards = Vec::new();

    let mut build_found = false;
    let mut sync_state_ty = String::new();
    let mut async_data_ty = String::new();
    let mut async_err_ty = String::new();
    let mut build_impl_body = String::new();

    while m_idx < body_tokens.len() {
        while m_idx < body_tokens.len() && is_punct(&body_tokens[m_idx], '#') {
            m_idx += 2;
        }
        if m_idx >= body_tokens.len() {
            break;
        }

        let mut vis_parts = Vec::new();
        if is_ident(&body_tokens[m_idx], "pub") {
            vis_parts.push("pub".to_string());
            m_idx += 1;
            if m_idx < body_tokens.len()
                && let TokenTree::Group(g) = &body_tokens[m_idx]
                && g.delimiter() == Delimiter::Parenthesis
            {
                vis_parts.push(g.to_string());
                m_idx += 1;
            }
        }
        let m_vis = if vis_parts.is_empty() {
            "pub".to_string()
        } else {
            vis_parts.join("")
        };

        if m_idx < body_tokens.len() && is_ident(&body_tokens[m_idx], "const") {
            m_idx += 1;
        }

        let mut m_is_async = false;
        if m_idx < body_tokens.len() && is_ident(&body_tokens[m_idx], "async") {
            m_is_async = true;
            m_idx += 1;
        }

        if m_idx >= body_tokens.len() || !is_ident(&body_tokens[m_idx], "fn") {
            while m_idx < body_tokens.len() && !is_punct(&body_tokens[m_idx], ';') {
                m_idx += 1;
            }
            m_idx += 1;
            continue;
        }
        m_idx += 1;

        let Some(TokenTree::Ident(fn_id)) = body_tokens.get(m_idx) else {
            return Err("expected method name after `fn`".into());
        };
        let fn_name = fn_id.to_string();
        m_idx += 1;

        if m_idx < body_tokens.len() && is_punct(&body_tokens[m_idx], '<') {
            skip_angle_brackets(&body_tokens, &mut m_idx)?;
        }

        let Some(TokenTree::Group(param_group)) = body_tokens.get(m_idx) else {
            return Err(format!("expected parameters on method `{fn_name}`"));
        };
        let params: Vec<Vec<TokenTree>> = split_top_level_commas(param_group.stream())
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect();
        m_idx += 1;

        let ret_start = m_idx;
        while m_idx < body_tokens.len() {
            if let TokenTree::Group(g) = &body_tokens[m_idx]
                && g.delimiter() == Delimiter::Brace
            {
                break;
            }
            m_idx += 1;
        }
        if m_idx >= body_tokens.len() {
            return Err(format!("missing body for method `{fn_name}`"));
        }
        let raw_ret = &body_tokens[ret_start..m_idx];
        m_idx += 1;

        let (ret_inner_tokens, ret_type) = if raw_ret.is_empty() {
            (Vec::new(), "()".to_string())
        } else if raw_ret.len() >= 2 && is_punct(&raw_ret[0], '-') && is_punct(&raw_ret[1], '>') {
            let slice = raw_ret[2..].to_vec();
            let s = tokens_to_string(&slice);
            (slice, s)
        } else {
            (Vec::new(), "()".to_string())
        };

        let ret_clause = if raw_ret.is_empty() {
            String::new()
        } else {
            format!(" -> {ret_type}")
        };

        if fn_name == "build" {
            build_found = true;
            match kind {
                NotifierMacroKind::Sync => {
                    if m_is_async {
                        return Err("use `#[async_notifier]` for `async fn build`".into());
                    }
                    if params.is_empty() || params.len() > 2 {
                        return Err(
                            "`build` in #[notifier] must take `(&self)` or `(&self, ref_: &mut Ref)`"
                                .into(),
                        );
                    }
                    sync_state_ty = ret_type;
                    build_impl_body = if params.len() == 2 {
                        format!("<{type_path}>::build(self, __ref)")
                    } else {
                        format!("let _ = __ref; <{type_path}>::build(self)")
                    };
                }
                NotifierMacroKind::Async => {
                    if m_is_async {
                        if params.len() != 1 {
                            return Err(
                                "`async fn build` in #[async_notifier] must take `(&self)`; to watch dependencies use `fn build(&'static self, ref_: &mut Ref) -> BoxFuture<Result<T, E>>`"
                                    .into(),
                            );
                        }
                        match extract_result_types(&ret_inner_tokens) {
                            Some((ok_t, err_t)) => {
                                async_data_ty = ok_t;
                                async_err_ty = err_t;
                                build_impl_body = format!(
                                    "let _ = __ref; ::statecraft_core::async_support::__box_pin(<{type_path}>::build(self))"
                                );
                            }
                            None => {
                                async_data_ty = ret_type;
                                async_err_ty = "::core::convert::Infallible".to_string();
                                build_impl_body = format!(
                                    "let _ = __ref; ::statecraft_core::async_support::__box_pin(async move {{ ::core::result::Result::Ok(<{type_path}>::build(self).await) }})"
                                );
                            }
                        }
                    } else {
                        if params.is_empty() || params.len() > 2 {
                            return Err(
                                "`fn build` in #[async_notifier] must take `(&self[, ref_: &mut Ref]) -> BoxFuture<Result<T, E>>`"
                                    .into(),
                            );
                        }
                        let inner = extract_generic_args_of(&ret_inner_tokens, "BoxFuture").ok_or(
                            "`fn build` in #[async_notifier] must return `BoxFuture<Result<T, E>>` or `BoxFuture<T>`",
                        )?;
                        let call = if params.len() == 2 {
                            format!("<{type_path}>::build(self, __ref)")
                        } else {
                            format!("let _ = __ref; <{type_path}>::build(self)")
                        };
                        match extract_result_types(&inner[0]) {
                            Some((ok_t, err_t)) => {
                                async_data_ty = ok_t;
                                async_err_ty = err_t;
                                build_impl_body = call;
                            }
                            None => {
                                async_data_ty = tokens_to_string(&inner[0]);
                                async_err_ty = "::core::convert::Infallible".to_string();
                                build_impl_body = format!(
                                    "let __fut = {{ {call} }}; ::statecraft_core::async_support::__box_pin(async move {{ ::core::result::Result::Ok(__fut.await) }})"
                                );
                            }
                        }
                    }
                }
                NotifierMacroKind::Stream => {
                    if m_is_async {
                        if params.len() != 2 {
                            return Err(
                                "`async fn build` in #[stream_notifier] must take `(&self, emitter: StreamEmitter<T[, E]>)`"
                                    .into(),
                            );
                        }
                        let (d_ty, e_ty) = extract_emitter_types_from_param(&params[1])?;
                        async_data_ty = d_ty;
                        async_err_ty = e_ty;
                        build_impl_body = format!(
                            "let _ = __ref; ::statecraft_core::async_support::async_stream(move |__emitter| <{type_path}>::build(self, __emitter))"
                        );
                    } else if params.len() == 3 {
                        // `(&self, ref_: &mut Ref, emitter: StreamEmitter<T[, E]>) -> BoxFuture<()>`
                        let (d_ty, e_ty) = extract_emitter_types_from_param(&params[2])?;
                        async_data_ty = d_ty;
                        async_err_ty = e_ty;
                        build_impl_body = format!(
                            "::statecraft_core::async_support::__build_emitter_stream(|__emitter| <{type_path}>::build(self, __ref, __emitter))"
                        );
                    } else if params.len() == 1 || params.len() == 2 {
                        let inner = extract_generic_args_of(&ret_inner_tokens, "BoxStream").ok_or(
                            "synchronous `fn build` without emitter in #[stream_notifier] must return `BoxStream<Result<T, E>>`",
                        )?;
                        let (d_ty, e_ty) = extract_result_types(&inner[0]).ok_or(
                            "`BoxStream` in #[stream_notifier] must yield `Result<T, E>`",
                        )?;
                        async_data_ty = d_ty;
                        async_err_ty = e_ty;
                        build_impl_body = if params.len() == 2 {
                            format!("<{type_path}>::build(self, __ref)")
                        } else {
                            format!("let _ = __ref; <{type_path}>::build(self)")
                        };
                    } else {
                        return Err("unsupported `build` signature in #[stream_notifier]".into());
                    }
                }
            }
        } else if params.len() >= 2
            && is_self_receiver(&params[0])
            && param_mentions_ident(&params[1], ctx_ident)
        {
            let mut decls = Vec::new();
            let mut calls = Vec::new();

            for (arg_i, p) in params.iter().skip(2).enumerate() {
                let colon_pos = p
                    .iter()
                    .position(|t| is_punct(t, ':'))
                    .ok_or_else(|| format!("expected `name: Type` in `{fn_name}`"))?;
                let pat_tokens = &p[..colon_pos];
                let ty_str = tokens_to_string(&p[colon_pos + 1..]);

                let arg_name = pat_tokens
                    .iter()
                    .rev()
                    .find_map(|t| match t {
                        TokenTree::Ident(id) if id.to_string() != "mut" => Some(id.to_string()),
                        _ => None,
                    })
                    .unwrap_or_else(|| format!("__arg{arg_i}"));

                decls.push(format!("{arg_name}: {ty_str}"));
                calls.push(arg_name);
            }

            let extra_params_decl = if decls.is_empty() {
                String::new()
            } else {
                format!(", {}", decls.join(", "))
            };
            let extra_args_call = if calls.is_empty() {
                String::new()
            } else {
                format!(", {}", calls.join(", "))
            };

            forwards.push(ForwardMethod {
                vis: m_vis,
                name: fn_name,
                extra_params_decl,
                extra_args_call,
                ret_clause,
            });
        }
    }

    if !build_found {
        return Err("notifier `impl` block must define a `build` method".into());
    }

    let mut forward_fns_code = String::new();
    for fw in forwards {
        forward_fns_code.push_str(&format!(
            r#"
            {vis} fn {name}(&mut self{extra_decl}){ret_clause} {{
                let __logic = self.0.logic();
                __logic.{name}(&mut self.0{extra_call})
            }}
            "#,
            vis = fw.vis,
            name = fw.name,
            extra_decl = fw.extra_params_decl,
            ret_clause = fw.ret_clause,
            extra_call = fw.extra_args_call,
        ));
    }

    let (trait_path, ctx_path, provider_struct_path, trait_impl_code) = match kind {
        NotifierMacroKind::Sync => (
            "::statecraft_core::provider::Notifier",
            "::statecraft_core::provider::NotifierContext",
            "::statecraft_core::provider::NotifierProvider",
            format!(
                r#"
                impl ::statecraft_core::provider::Notifier for {type_path} {{
                    type State = {sync_state_ty};
                    type Handle<'a> = {handle_ident}<'a, {type_path}>;

                    fn build(
                        &self,
                        __ref: &mut ::statecraft_core::reference::Ref<'_>,
                    ) -> Self::State {{
                        {build_impl_body}
                    }}

                    fn make_handle<'a>(
                        __ctx: ::statecraft_core::provider::NotifierContext<'a, Self>,
                    ) -> Self::Handle<'a> {{
                        {handle_ident}(__ctx)
                    }}
                }}
                "#
            ),
        ),
        NotifierMacroKind::Async => (
            "::statecraft_core::provider::AsyncNotifier",
            "::statecraft_core::provider::AsyncNotifierContext",
            "::statecraft_core::provider::AsyncNotifierProvider",
            format!(
                r#"
                impl ::statecraft_core::provider::AsyncNotifier for {type_path} {{
                    type Data = {async_data_ty};
                    type Error = {async_err_ty};
                    type Handle<'a> = {handle_ident}<'a, {type_path}>;

                    fn build(
                        &'static self,
                        __ref: &mut ::statecraft_core::reference::Ref<'_>,
                    ) -> ::statecraft_core::async_support::BoxFuture<
                        ::core::result::Result<Self::Data, Self::Error>,
                    > {{
                        {build_impl_body}
                    }}

                    fn make_handle<'a>(
                        __ctx: ::statecraft_core::provider::AsyncNotifierContext<'a, Self>,
                    ) -> Self::Handle<'a> {{
                        {handle_ident}(__ctx)
                    }}
                }}
                "#
            ),
        ),
        NotifierMacroKind::Stream => (
            "::statecraft_core::provider::StreamNotifier",
            "::statecraft_core::provider::StreamNotifierContext",
            "::statecraft_core::provider::StreamNotifierProvider",
            format!(
                r#"
                impl ::statecraft_core::provider::StreamNotifier for {type_path} {{
                    type Data = {async_data_ty};
                    type Error = {async_err_ty};
                    type Handle<'a> = {handle_ident}<'a, {type_path}>;

                    fn build(
                        &'static self,
                        __ref: &mut ::statecraft_core::reference::Ref<'_>,
                    ) -> ::statecraft_core::async_support::BoxStream<
                        ::core::result::Result<Self::Data, Self::Error>,
                    > {{
                        {build_impl_body}
                    }}

                    fn make_handle<'a>(
                        __ctx: ::statecraft_core::provider::StreamNotifierContext<'a, Self>,
                    ) -> Self::Handle<'a> {{
                        {handle_ident}(__ctx)
                    }}
                }}
                "#
            ),
        ),
    };

    let static_provider_code = if let Some(raw_name) = opts.provider_name {
        let static_name = if raw_name.is_empty() {
            to_screaming_snake_case(&base_ident)
        } else {
            raw_name
        };
        let init_expr = opts.init_expr.unwrap_or_else(|| type_path.clone());
        let auto_dispose_chain = if opts.auto_dispose {
            ".auto_dispose()"
        } else {
            ""
        };
        let lower_name = static_name.to_ascii_lowercase();
        format!(
            r#"
            pub static {static_name}: {provider_struct_path}<{type_path}> =
                {provider_struct_path}::new("{lower_name}", {init_expr}){auto_dispose_chain};
            "#
        )
    } else {
        String::new()
    };

    let generated = format!(
        r#"
        {original_impl}

        const _: () = {{
            pub struct {handle_ident}<'a, __N: {trait_path}>(
                {ctx_path}<'a, __N>,
            );

            impl<'a, __N: {trait_path}> ::core::ops::Deref
                for {handle_ident}<'a, __N>
            {{
                type Target = {ctx_path}<'a, __N>;
                fn deref(&self) -> &Self::Target {{
                    &self.0
                }}
            }}

            impl<'a, __N: {trait_path}> ::core::ops::DerefMut
                for {handle_ident}<'a, __N>
            {{
                fn deref_mut(&mut self) -> &mut Self::Target {{
                    &mut self.0
                }}
            }}

            impl<'a> {handle_ident}<'a, {type_path}> {{
                {forward_fns_code}
            }}

            {trait_impl_code}
        }};

        {static_provider_code}
        "#
    );

    generated
        .parse()
        .map_err(|e| format!("failed to parse generated notifier tokens: {e}"))
}

/// Extracts `<Arg1, Arg2, ...>` from a type ending in `TargetIdent<...>`.
fn extract_generic_args_of(tokens: &[TokenTree], target_ident: &str) -> Option<Vec<Vec<TokenTree>>> {
    let pos = tokens
        .iter()
        .rposition(|t| matches!(t, TokenTree::Ident(id) if id.to_string() == target_ident))?;
    let after = &tokens[pos + 1..];
    if after.is_empty() || !is_punct(&after[0], '<') {
        return None;
    }

    let mut depth = 0usize;
    let mut inner = Vec::new();
    for tt in after {
        if is_punct(tt, '<') {
            depth += 1;
            if depth > 1 {
                inner.push(tt.clone());
            }
        } else if is_punct(tt, '>') {
            depth -= 1;
            if depth == 0 {
                let inner_stream: TokenStream = inner.into_iter().collect();
                return Some(
                    split_top_level_commas(inner_stream)
                        .into_iter()
                        .filter(|a| !a.is_empty())
                        .collect(),
                );
            }
            inner.push(tt.clone());
        } else if depth >= 1 {
            inner.push(tt.clone());
        }
    }
    None
}

fn extract_result_types(tokens: &[TokenTree]) -> Option<(String, String)> {
    // Only match if the outer type itself is `Result<T, E>` (not e.g. `Option<Result<T, E>>`).
    let mut idx = 0;
    while idx + 2 < tokens.len()
        && matches!(&tokens[idx], TokenTree::Ident(_))
        && is_punct(&tokens[idx + 1], ':')
        && is_punct(&tokens[idx + 2], ':')
    {
        idx += 3;
    }
    if idx >= tokens.len() || !is_ident(&tokens[idx], "Result") {
        return None;
    }
    let args = extract_generic_args_of(&tokens[idx..], "Result")?;
    if args.len() != 2 {
        return None;
    }
    Some((tokens_to_string(&args[0]), tokens_to_string(&args[1])))
}

fn extract_emitter_types_from_param(param: &[TokenTree]) -> Result<(String, String), String> {
    let colon = param
        .iter()
        .position(|t| is_punct(t, ':'))
        .ok_or("expected `emitter: StreamEmitter<T[, E]>`")?;
    let ty_tokens = &param[colon + 1..];
    let args = extract_generic_args_of(ty_tokens, "StreamEmitter")
        .ok_or("expected parameter of type `StreamEmitter<T>` or `StreamEmitter<T, E>`")?;
    match args.len() {
        1 => Ok((tokens_to_string(&args[0]), "&'static str".to_string())),
        2 => Ok((tokens_to_string(&args[0]), tokens_to_string(&args[1]))),
        _ => Err("`StreamEmitter` expects 1 or 2 generic type arguments".into()),
    }
}

fn is_punct(tt: &TokenTree, ch: char) -> bool {
    matches!(tt, TokenTree::Punct(p) if p.as_char() == ch)
}

fn is_ident(tt: &TokenTree, expected: &str) -> bool {
    matches!(tt, TokenTree::Ident(id) if id.to_string() == expected)
}

fn is_self_receiver(param: &[TokenTree]) -> bool {
    param.iter().any(|t| is_ident(t, "self"))
}

fn param_mentions_ident(param: &[TokenTree], ident_name: &str) -> bool {
    param.iter().any(|t| is_ident(t, ident_name))
}

fn skip_angle_brackets(tokens: &[TokenTree], idx: &mut usize) -> Result<(), String> {
    let mut depth = 0usize;
    while *idx < tokens.len() {
        if is_punct(&tokens[*idx], '<') {
            depth += 1;
        } else if is_punct(&tokens[*idx], '>') {
            depth -= 1;
            if depth == 0 {
                *idx += 1;
                return Ok(());
            }
        }
        *idx += 1;
    }
    Err("unclosed `<...>` generic parameter list".into())
}

fn split_top_level_commas(stream: TokenStream) -> Vec<Vec<TokenTree>> {
    let mut parts = Vec::new();
    let mut current = Vec::new();
    let mut angle_depth = 0usize;

    for tt in stream {
        if is_punct(&tt, '<') {
            angle_depth += 1;
            current.push(tt);
        } else if is_punct(&tt, '>') && angle_depth > 0 {
            angle_depth -= 1;
            current.push(tt);
        } else if is_punct(&tt, ',') && angle_depth == 0 {
            parts.push(core::mem::take(&mut current));
        } else {
            current.push(tt);
        }
    }
    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

fn tokens_to_string(tokens: &[TokenTree]) -> String {
    let mut s = TokenStream::new();
    s.extend(tokens.iter().cloned());
    s.to_string()
}

fn to_screaming_snake_case(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 4);
    let chars: Vec<char> = input.chars().collect();

    for (i, &ch) in chars.iter().enumerate() {
        if ch == '_' {
            if !out.ends_with('_') {
                out.push('_');
            }
            continue;
        }
        if ch.is_ascii_uppercase() && i > 0 {
            let prev = chars[i - 1];
            let next_is_lower = chars.get(i + 1).is_some_and(|c| c.is_ascii_lowercase());
            if prev.is_ascii_lowercase()
                || prev.is_ascii_digit()
                || (prev.is_ascii_uppercase() && next_is_lower)
            {
                if !out.ends_with('_') {
                    out.push('_');
                }
            }
        }
        out.push(ch.to_ascii_uppercase());
    }
    out
}

fn compile_error(message: &str) -> TokenStream {
    let mut tokens = Vec::new();
    tokens.push(TokenTree::Punct(Punct::new(':', Spacing::Joint)));
    tokens.push(TokenTree::Punct(Punct::new(':', Spacing::Alone)));
    tokens.push(TokenTree::Ident(Ident::new("core", Span::call_site())));
    tokens.push(TokenTree::Punct(Punct::new(':', Spacing::Joint)));
    tokens.push(TokenTree::Punct(Punct::new(':', Spacing::Alone)));
    tokens.push(TokenTree::Ident(Ident::new(
        "compile_error",
        Span::call_site(),
    )));
    tokens.push(TokenTree::Punct(Punct::new('!', Spacing::Alone)));
    let msg_lit = proc_macro::Literal::string(message);
    tokens.push(TokenTree::Group(Group::new(
        Delimiter::Parenthesis,
        TokenTree::Literal(msg_lit).into(),
    )));
    tokens.push(TokenTree::Punct(Punct::new(';', Spacing::Alone)));
    tokens.into_iter().collect()
}
