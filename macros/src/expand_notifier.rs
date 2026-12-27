use proc_macro::{TokenStream, TokenTree};

use crate::{
    ast::{ParsedImpl, ParsedMethod},
    attrs::NotifierAttr,
    token_utils::{
        extract_emitter_types_from_param, extract_generic_args_of, extract_result_types, is_punct,
        is_self_receiver, param_mentions_ident, to_screaming_snake_case, tokens_to_string,
    },
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotifierMacroKind {
    Sync,
    Async,
    Stream,
}

impl NotifierMacroKind {
    fn ctx_ident(self) -> &'static str {
        match self {
            Self::Sync => "NotifierContext",
            Self::Async => "AsyncNotifierContext",
            Self::Stream => "StreamNotifierContext",
        }
    }

    fn trait_path(self) -> &'static str {
        match self {
            Self::Sync => "::statecraft_core::provider::Notifier",
            Self::Async => "::statecraft_core::provider::AsyncNotifier",
            Self::Stream => "::statecraft_core::provider::StreamNotifier",
        }
    }

    fn ctx_path(self) -> &'static str {
        match self {
            Self::Sync => "::statecraft_core::provider::NotifierContext",
            Self::Async => "::statecraft_core::provider::AsyncNotifierContext",
            Self::Stream => "::statecraft_core::provider::StreamNotifierContext",
        }
    }

    fn provider_struct_path(self) -> &'static str {
        match self {
            Self::Sync => "::statecraft_core::provider::NotifierProvider",
            Self::Async => "::statecraft_core::provider::AsyncNotifierProvider",
            Self::Stream => "::statecraft_core::provider::StreamNotifierProvider",
        }
    }
}

enum ResolvedBuild {
    Sync { state_ty: String, body: String },
    Async { data_ty: String, err_ty: String, body: String },
    Stream { data_ty: String, err_ty: String, body: String },
}

pub(crate) fn expand_any_notifier(
    attr: TokenStream,
    item: TokenStream,
    kind: NotifierMacroKind,
) -> Result<TokenStream, String> {
    let opts = NotifierAttr::parse(attr)?;
    let parsed_impl = ParsedImpl::parse(item)?;
    let handle_ident = format!("{}Handle", parsed_impl.base_ident);

    let build_method = parsed_impl
        .methods
        .iter()
        .find(|m| m.name == "build")
        .ok_or("notifier `impl` block must define a `build` method")?;

    let resolved_build = resolve_build_method(kind, &parsed_impl.type_path, build_method)?;

    let mut forward_fns_code = String::new();
    for method in &parsed_impl.methods {
        if method.name == "build" {
            continue;
        }
        if let Some(code) = try_render_forward_method(method, kind.ctx_ident())? {
            forward_fns_code.push_str(&code);
        }
    }

    let trait_impl_code =
        render_notifier_trait_impl(&parsed_impl.type_path, &handle_ident, &resolved_build);
    let static_provider_code = render_optional_static_provider(&opts, &parsed_impl, kind);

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
        "#,
        original_impl = parsed_impl.original_impl,
        trait_path = kind.trait_path(),
        ctx_path = kind.ctx_path(),
        type_path = parsed_impl.type_path,
    );

    generated
        .parse()
        .map_err(|e| format!("failed to parse generated notifier tokens: {e}"))
}

fn resolve_build_method(
    kind: NotifierMacroKind,
    type_path: &str,
    m: &ParsedMethod,
) -> Result<ResolvedBuild, String> {
    match kind {
        NotifierMacroKind::Sync => {
            if m.is_async {
                return Err("use `#[async_notifier]` for `async fn build`".into());
            }
            if m.params.is_empty() || m.params.len() > 2 {
                return Err(
                    "`build` in #[notifier] must take `(&self)` or `(&self, ref_: &mut Ref)`"
                        .into(),
                );
            }
            let body = if m.params.len() == 2 {
                format!("<{type_path}>::build(self, __ref)")
            } else {
                format!("let _ = __ref; <{type_path}>::build(self)")
            };
            Ok(ResolvedBuild::Sync {
                state_ty: m.ret_type.clone(),
                body,
            })
        }
        NotifierMacroKind::Async => resolve_async_notifier_build(type_path, m),
        NotifierMacroKind::Stream => resolve_stream_notifier_build(type_path, m),
    }
}

fn resolve_async_notifier_build(type_path: &str, m: &ParsedMethod) -> Result<ResolvedBuild, String> {
    if m.is_async {
        if m.params.len() != 1 {
            return Err(
                "`async fn build` in #[async_notifier] must take `(&self)`; to watch dependencies use `fn build(&'static self, ref_: &mut Ref) -> BoxFuture<Result<T, E>>`"
                    .into(),
            );
        }
        return Ok(match extract_result_types(&m.ret_tokens) {
            Some((data_ty, err_ty)) => ResolvedBuild::Async {
                data_ty,
                err_ty,
                body: format!(
                    "let _ = __ref; ::statecraft_core::async_support::__box_pin(<{type_path}>::build(self))"
                ),
            },
            None => ResolvedBuild::Async {
                data_ty: m.ret_type.clone(),
                err_ty: "::core::convert::Infallible".to_string(),
                body: format!(
                    "let _ = __ref; ::statecraft_core::async_support::__box_pin(async move {{ ::core::result::Result::Ok(<{type_path}>::build(self).await) }})"
                ),
            },
        });
    }

    if m.params.is_empty() || m.params.len() > 2 {
        return Err(
            "`fn build` in #[async_notifier] must take `(&self[, ref_: &mut Ref]) -> BoxFuture<Result<T, E>>`"
                .into(),
        );
    }
    let inner = extract_generic_args_of(&m.ret_tokens, "BoxFuture").ok_or(
        "`fn build` in #[async_notifier] must return `BoxFuture<Result<T, E>>` or `BoxFuture<T>`",
    )?;
    let call = if m.params.len() == 2 {
        format!("<{type_path}>::build(self, __ref)")
    } else {
        format!("let _ = __ref; <{type_path}>::build(self)")
    };

    Ok(match extract_result_types(&inner[0]) {
        Some((data_ty, err_ty)) => ResolvedBuild::Async {
            data_ty,
            err_ty,
            body: call,
        },
        None => ResolvedBuild::Async {
            data_ty: tokens_to_string(&inner[0]),
            err_ty: "::core::convert::Infallible".to_string(),
            body: format!(
                "let __fut = {{ {call} }}; ::statecraft_core::async_support::__box_pin(async move {{ ::core::result::Result::Ok(__fut.await) }})"
            ),
        },
    })
}

fn resolve_stream_notifier_build(
    type_path: &str,
    m: &ParsedMethod,
) -> Result<ResolvedBuild, String> {
    if m.is_async {
        if m.params.len() != 2 {
            return Err(
                "`async fn build` in #[stream_notifier] must take `(&self, emitter: StreamEmitter<T[, E]>)`"
                    .into(),
            );
        }
        let (data_ty, err_ty) = extract_emitter_types_from_param(&m.params[1])?;
        return Ok(ResolvedBuild::Stream {
            data_ty,
            err_ty,
            body: format!(
                "let _ = __ref; ::statecraft_core::async_support::async_stream(move |__emitter| <{type_path}>::build(self, __emitter))"
            ),
        });
    }

    if m.params.len() == 3 {
        let (data_ty, err_ty) = extract_emitter_types_from_param(&m.params[2])?;
        return Ok(ResolvedBuild::Stream {
            data_ty,
            err_ty,
            body: format!(
                "::statecraft_core::async_support::__build_emitter_stream(|__emitter| <{type_path}>::build(self, __ref, __emitter))"
            ),
        });
    }

    if m.params.len() == 1 || m.params.len() == 2 {
        let inner = extract_generic_args_of(&m.ret_tokens, "BoxStream").ok_or(
            "synchronous `fn build` without emitter in #[stream_notifier] must return `BoxStream<Result<T, E>>`",
        )?;
        let (data_ty, err_ty) = extract_result_types(&inner[0])
            .ok_or("`BoxStream` in #[stream_notifier] must yield `Result<T, E>`")?;
        let body = if m.params.len() == 2 {
            format!("<{type_path}>::build(self, __ref)")
        } else {
            format!("let _ = __ref; <{type_path}>::build(self)")
        };
        return Ok(ResolvedBuild::Stream {
            data_ty,
            err_ty,
            body,
        });
    }

    Err("unsupported `build` signature in #[stream_notifier]".into())
}

fn try_render_forward_method(
    method: &ParsedMethod,
    ctx_ident: &str,
) -> Result<Option<String>, String> {
    if method.params.len() < 2
        || !is_self_receiver(&method.params[0])
        || !param_mentions_ident(&method.params[1], ctx_ident)
    {
        return Ok(None);
    }

    let mut decls = Vec::new();
    let mut calls = Vec::new();

    for (arg_i, p) in method.params.iter().skip(2).enumerate() {
        let colon_pos = p
            .iter()
            .position(|t| is_punct(t, ':'))
            .ok_or_else(|| format!("expected `name: Type` in `{}`", method.name))?;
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

    let extra_decl = if decls.is_empty() {
        String::new()
    } else {
        format!(", {}", decls.join(", "))
    };
    let extra_call = if calls.is_empty() {
        String::new()
    } else {
        format!(", {}", calls.join(", "))
    };
    let ret_clause = if method.has_explicit_return {
        format!(" -> {}", method.ret_type)
    } else {
        String::new()
    };

    Ok(Some(format!(
        r#"
        {vis} fn {name}(&mut self{extra_decl}){ret_clause} {{
            let __logic = self.0.logic();
            __logic.{name}(&mut self.0{extra_call})
        }}
        "#,
        vis = method.vis,
        name = method.name,
    )))
}

fn render_notifier_trait_impl(
    type_path: &str,
    handle_ident: &str,
    resolved: &ResolvedBuild,
) -> String {
    match resolved {
        ResolvedBuild::Sync { state_ty, body } => format!(
            r#"
            impl ::statecraft_core::provider::Notifier for {type_path} {{
                type State = {state_ty};
                type Handle<'a> = {handle_ident}<'a, {type_path}>;

                fn build(
                    &self,
                    __ref: &mut ::statecraft_core::reference::Ref<'_>,
                ) -> Self::State {{
                    {body}
                }}

                fn make_handle<'a>(
                    __ctx: ::statecraft_core::provider::NotifierContext<'a, Self>,
                ) -> Self::Handle<'a> {{
                    {handle_ident}(__ctx)
                }}
            }}
            "#
        ),
        ResolvedBuild::Async {
            data_ty,
            err_ty,
            body,
        } => format!(
            r#"
            impl ::statecraft_core::provider::AsyncNotifier for {type_path} {{
                type Data = {data_ty};
                type Error = {err_ty};
                type Handle<'a> = {handle_ident}<'a, {type_path}>;

                fn build(
                    &'static self,
                    __ref: &mut ::statecraft_core::reference::Ref<'_>,
                ) -> ::statecraft_core::async_support::BoxFuture<
                    ::core::result::Result<Self::Data, Self::Error>,
                > {{
                    {body}
                }}

                fn make_handle<'a>(
                    __ctx: ::statecraft_core::provider::AsyncNotifierContext<'a, Self>,
                ) -> Self::Handle<'a> {{
                    {handle_ident}(__ctx)
                }}
            }}
            "#
        ),
        ResolvedBuild::Stream {
            data_ty,
            err_ty,
            body,
        } => format!(
            r#"
            impl ::statecraft_core::provider::StreamNotifier for {type_path} {{
                type Data = {data_ty};
                type Error = {err_ty};
                type Handle<'a> = {handle_ident}<'a, {type_path}>;

                fn build(
                    &'static self,
                    __ref: &mut ::statecraft_core::reference::Ref<'_>,
                ) -> ::statecraft_core::async_support::BoxStream<
                    ::core::result::Result<Self::Data, Self::Error>,
                > {{
                    {body}
                }}

                fn make_handle<'a>(
                    __ctx: ::statecraft_core::provider::StreamNotifierContext<'a, Self>,
                ) -> Self::Handle<'a> {{
                    {handle_ident}(__ctx)
                }}
            }}
            "#
        ),
    }
}

fn render_optional_static_provider(
    opts: &NotifierAttr,
    parsed_impl: &ParsedImpl,
    kind: NotifierMacroKind,
) -> String {
    let Some(raw_name) = &opts.provider_name else {
        return String::new();
    };
    let static_name = if raw_name.is_empty() {
        to_screaming_snake_case(&parsed_impl.base_ident)
    } else {
        raw_name.clone()
    };
    let init_expr = opts
        .init_expr
        .clone()
        .unwrap_or_else(|| parsed_impl.type_path.clone());
    let auto_dispose_chain = if opts.auto_dispose {
        ".auto_dispose()"
    } else {
        ""
    };
    let lower_name = static_name.to_ascii_lowercase();
    let provider_struct_path = kind.provider_struct_path();
    let type_path = &parsed_impl.type_path;

    format!(
        r#"
        pub static {static_name}: {provider_struct_path}<{type_path}> =
            {provider_struct_path}::new("{lower_name}", {init_expr}){auto_dispose_chain};
        "#
    )
}
