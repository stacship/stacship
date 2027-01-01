//! `#[stacship::agent]`. Use it through the `stacship` crate.

use proc_macro::TokenStream;
use proc_macro2::Span;
use quote::quote;
use syn::parse::Parser;
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::{Error, Expr, ExprLit, FnArg, ItemFn, Lit, Meta, Result, ReturnType, Token, Type, parse_macro_input};

/// It's part of an address and of an export.
const MAX_NAME: usize = 60;

/// Make `async fn(&Run, Input) -> Result<Output>` an agent named after the function.
///
/// Its doc comment is the description that people and coding agents see. Options, separated by commas:
///
/// - `public`: anyone with a public key can start it, and not only secret keys.
/// - `signed_in`: every signed-in user of the app can start it, but nobody who only has the public key.
/// - `skip_policies`: it uses the database and files without policies, whoever starts it. An agent that is also `public`
///   or `signed_in` has to be approved by a person when it's deployed.
#[proc_macro_attribute]
pub fn agent(options: TokenStream, item: TokenStream) -> TokenStream {
    let function = parse_macro_input!(item as ItemFn);

    expand(&options.into(), &function)
        .unwrap_or_else(|error| {
            let error = error.to_compile_error();
            quote!(#function #error)
        })
        .into()
}

fn expand(options: &proc_macro2::TokenStream, function: &ItemFn) -> Result<proc_macro2::TokenStream> {
    let (mut public, mut signed_in, mut skips_policies) = (false, false, false);
    let options = Punctuated::<Meta, Token![,]>::parse_terminated.parse2(options.clone())?;
    for option in &options {
        match option {
            Meta::Path(path) if path.is_ident("public") => public = true,
            Meta::Path(path) if path.is_ident("signed_in") => signed_in = true,
            Meta::Path(path) if path.is_ident("skip_policies") => skips_policies = true,
            _ => {
                return Err(Error::new_spanned(
                    option,
                    "the options are `public`, which lets anyone with a public key start the agent, `signed_in`, which \
                     lets every signed-in user start it, and `skip_policies`, which lets it use every row and file",
                ));
            }
        }
    }
    if public && signed_in {
        return Err(Error::new_spanned(
            &options,
            "`public` already lets signed-in users start the agent. Use `signed_in` alone if only they may",
        ));
    }
    let signature = &function.sig;
    if signature.asyncness.is_none() {
        return Err(Error::new(signature.fn_token.span(), "an agent must be an `async fn`"));
    }
    if !signature.generics.params.is_empty() {
        return Err(Error::new_spanned(&signature.generics, "an agent can't be generic"));
    }
    let name = signature.ident.to_string();
    let fits = |letter: char| letter.is_ascii_lowercase() || letter.is_ascii_digit() || letter == '_';
    if name.len() > MAX_NAME || !name.chars().all(fits) {
        return Err(Error::new(
            signature.ident.span(),
            format!(
                "an agent's name has only a-z, 0-9 and _, and {MAX_NAME} characters at most, such as `menu_editor`"
            ),
        ));
    }
    if matches!(signature.output, ReturnType::Default) {
        return Err(Error::new(
            signature.ident.span(),
            "an agent returns a `Result`. Add `-> Result<()>`, or the type of its output instead of `()`",
        ));
    }
    let input = match signature.inputs.iter().collect::<Vec<_>>()[..] {
        [FnArg::Typed(run), FnArg::Typed(input)] if matches!(*run.ty, Type::Reference(_)) => &input.ty,
        _ => {
            return Err(Error::new(
                signature.ident.span(),
                "an agent takes two arguments: `run: &Run` and its input, such as `input: Input`",
            ));
        }
    };

    let ident = &signature.ident;
    let description = description(function);
    let start = syn::LitStr::new(&format!("stacship_agent_{name}"), Span::call_site());
    let describe = syn::LitStr::new(&format!("stacship_describe_{name}"), Span::call_site());

    Ok(quote! {
        #function

        const _: () = {
            #[unsafe(export_name = #start)]
            extern "C" fn start(pointer: *mut u8, length: usize) {
                ::stacship::rt::start(pointer, length, |run, input| async move {
                    #ident(&run, ::stacship::rt::input::<#input>(input)?).await
                });
            }

            #[unsafe(export_name = #describe)]
            extern "C" fn describe() -> u64 {
                ::stacship::rt::describe::<#input>(#name, #description, #public, #signed_in, #skips_policies)
            }
        };
    })
}

/// The function's doc comment.
fn description(function: &ItemFn) -> String {
    let lines: Vec<String> = function
        .attrs
        .iter()
        .filter_map(|attribute| match &attribute.meta {
            Meta::NameValue(meta) if meta.path.is_ident("doc") => match &meta.value {
                Expr::Lit(ExprLit {
                    lit: Lit::Str(text), ..
                }) => Some(text.value().trim().to_owned()),
                _ => None,
            },
            _ => None,
        })
        .collect();

    lines.join("\n").trim().to_owned()
}
