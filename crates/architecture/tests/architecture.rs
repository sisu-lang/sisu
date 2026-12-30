//! The compiler's modules depend on each other in pipeline order: a top-level module of `src/`
//! uses only the modules of its own layer and of earlier layers. The test reads the source with
//! `syn` from `lib.rs` through each `mod` item, and skips the items under `#[cfg(test)]`. It also
//! checks each field count that `docs/register.md` gives for a struct. It checks that the compiler
//! turns on no feature in a package that the runtime archives link. It also checks that the codegen
//! tests optimize a module only at the level that built it. It also caps `TypeKind::Infer`
//! matches outside `check/infer`. Wildcard ratchets also cap `match` wildcard arms over
//! `TypeKind`, `tir::ExprKind`, `mir::Projection`, and `mir::Terminator`. It also forbids rest
//! patterns in `coverage.rs` walkers and raw optional-chain or comment `find` calls in `check/`.
//! It also checks that every entry in `fuzz/known_gaps.txt` names an existing non-test function.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use syn::visit::{self, Visit};

/// The top-level modules of `src/`, in pipeline order: the shared modules first, then the stages
/// and the IR modules they share, then the modules that run the stages, then the fuzz modules.
/// `crate` names the items of `lib.rs`.
const LAYERS: &[&[&str]] = &[
    &["source", "symbol", "graph", "diagnostic"],
    &["lexer"],
    &["ast"],
    &["parser"],
    // `types` names the ids of `tir`, and `tir` holds types.
    &["tir", "types", "number"],
    &["lang", "conformance", "payload_limit"],
    &["check"],
    &["mono"],
    &["mir"],
    &["codegen"],
    &["link"],
    &[
        "crate",
        "front_end",
        "coverage",
        "timings",
        "report",
        "run",
        "args",
        "test_runner",
    ],
    &["fuzz", "fuzz_program", "generate"],
];

/// The uses of a later layer that stay, as `(user, used, reason)`. The list holds no entry that
/// no use needs.
const BACK_EDGES: &[(&str, &str, &str)] = &[
    (
        "check",
        "front_end",
        "front_end builds the prelude program once, and each check reads it",
    ),
    (
        "diagnostic",
        "conformance",
        "the registry quotes the choice depth limit that conformance owns",
    ),
    (
        "diagnostic",
        "payload_limit",
        "the registry quotes the payload limit that payload_limit owns",
    ),
    (
        "codegen",
        "crate",
        "`STACK_SIZE` is the one item of the crate root that codegen uses. It stays there, where \
         `main.rs` and the fuzz targets read it as `sisuc::STACK_SIZE`; the scheduler gives it to \
         its workers",
    ),
    (
        "link",
        "crate",
        "`Allocator` is a command-line choice in lib.rs, and link picks the runtime by it",
    ),
];

fn layer(module: &str) -> Option<usize> {
    LAYERS.iter().position(|layer| layer.contains(&module))
}

fn is_test(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("cfg")
            && attr
                .parse_args::<syn::Ident>()
                .is_ok_and(|arg| arg == "test")
    })
}

/// The top-level modules each top-level module uses, from one file. `module` is the path of the
/// module that the visitor is in, from the crate root; `mod_dir` is the directory where its
/// out-of-line child modules live; `top` is the modules `lib.rs` declares.
struct Uses<'a> {
    file: &'a Path,
    mod_dir: PathBuf,
    module: Vec<String>,
    top: &'a [String],
    /// `(user, used)` to the first file that has the use.
    edges: &'a mut BTreeMap<(String, String), PathBuf>,
    /// Out-of-line `mod name;` items, as the module path and its resolved file.
    pending: Vec<(Vec<String>, PathBuf)>,
}

impl Uses<'_> {
    /// Records the use of `path`, written in the current module, when it leaves its top-level
    /// module.
    fn record(&mut self, path: &[String]) {
        let mut at = self.module.clone();
        let mut rest = path;
        match rest.first().map(String::as_str) {
            Some("crate") => {
                at.clear();
                rest = &rest[1..];
            }
            Some("self" | "super") => {
                while let Some(first) = rest.first() {
                    match first.as_str() {
                        "self" => {}
                        "super" => {
                            at.pop();
                        }
                        _ => break,
                    }
                    rest = &rest[1..];
                }
            }
            // A bare path names a module only in `lib.rs`; elsewhere it starts at a local name.
            _ if !self.module.is_empty() => return,
            _ => {}
        }
        let target = match at.first() {
            Some(top) => top.clone(),
            // A path to the root itself, such as `use crate as c;` or `use crate::*;`, uses it all.
            None => match rest.first() {
                Some(name) if self.top.contains(name) => name.clone(),
                _ => "crate".to_owned(),
            },
        };
        let user = self
            .module
            .first()
            .map_or("crate", String::as_str)
            .to_owned();
        if user != target {
            self.edges
                .entry((user, target))
                .or_insert_with(|| self.file.to_owned());
        }
    }

    fn use_tree(&mut self, prefix: &mut Vec<String>, tree: &syn::UseTree) {
        match tree {
            syn::UseTree::Path(path) => {
                prefix.push(path.ident.to_string());
                self.use_tree(prefix, &path.tree);
                prefix.pop();
            }
            syn::UseTree::Name(name) => self.use_path(prefix, &name.ident),
            syn::UseTree::Rename(rename) => self.use_path(prefix, &rename.ident),
            syn::UseTree::Glob(_) => self.record(prefix),
            syn::UseTree::Group(group) => {
                for tree in &group.items {
                    self.use_tree(prefix, tree);
                }
            }
        }
    }

    fn use_path(&mut self, prefix: &[String], ident: &syn::Ident) {
        let mut path = prefix.to_vec();
        path.push(ident.to_string());
        self.record(&path);
    }
}

impl<'ast> Visit<'ast> for Uses<'_> {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        if let syn::Item::ExternCrate(i) = item
            && i.ident == "self"
        {
            // The paths through the alias are bare, so the test cannot see them.
            panic!(
                "{} should write `crate::`, not an `extern crate self` alias",
                self.file.display()
            );
        }
        if !item_attrs(item).is_some_and(is_test) {
            visit::visit_item(self, item);
        }
    }

    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        let name = item.ident.to_string();
        self.module.push(name.clone());
        match &item.content {
            Some(_) => {
                self.mod_dir.push(&name);
                visit::visit_item_mod(self, item);
                self.mod_dir.pop();
            }
            None => self
                .pending
                .push((self.module.clone(), module_file_in(&self.mod_dir, &name))),
        }
        self.module.pop();
    }

    fn visit_impl_item(&mut self, item: &'ast syn::ImplItem) {
        if !impl_item_attrs(item).is_some_and(is_test) {
            visit::visit_impl_item(self, item);
        }
    }

    fn visit_field(&mut self, field: &'ast syn::Field) {
        if !is_test(&field.attrs) {
            visit::visit_field(self, field);
        }
    }

    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        // A `pub use` in lib.rs is the crate's interface, for the fuzz targets, not a use.
        let interface = self.module.is_empty() && matches!(item.vis, syn::Visibility::Public(_));
        if !interface {
            self.use_tree(&mut Vec::new(), &item.tree);
        }
    }

    // shortcut: the test does not read a path inside a macro's tokens. It also does not see a
    // method that an inherent `impl` in another module adds. Parse the tokens, or map each impl to
    // its module, if a use hides there.
    fn visit_path(&mut self, path: &'ast syn::Path) {
        let segments: Vec<String> = path
            .segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect();
        if segments.len() > 1 {
            self.record(&segments);
        }
        visit::visit_path(self, path);
    }
}

/// The directory where out-of-line modules declared in `parent` live.
fn module_dir(parent: &Path) -> PathBuf {
    let stem = parent.file_stem().and_then(|s| s.to_str());
    let dir = parent
        .parent()
        .expect("a source file should have a directory");
    match stem {
        Some("lib" | "main" | "mod") => dir.to_owned(),
        _ => dir.join(stem.expect("a source file name should be UTF-8")),
    }
}

fn module_file_in(dir: &Path, name: &str) -> PathBuf {
    let flat = dir.join(format!("{name}.rs"));
    if flat.exists() {
        flat
    } else {
        dir.join(name).join("mod.rs")
    }
}

/// The file of the out-of-line module `name`, declared in `parent`.
fn module_file(parent: &Path, name: &str) -> PathBuf {
    module_file_in(&module_dir(parent), name)
}

fn source(path: &Path) -> syn::File {
    let text = fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("{} should be readable: {e}", path.display()));
    syn::parse_file(&text).unwrap_or_else(|e| panic!("{} should parse: {e}", path.display()))
}

fn sisuc_src() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../sisuc/src")
}

fn lib() -> PathBuf {
    sisuc_src().join("lib.rs")
}

/// The top-level modules that `lib.rs` declares, outside test code.
fn top_modules() -> Vec<String> {
    source(&lib())
        .items
        .iter()
        .filter_map(|item| match item {
            syn::Item::Mod(m) if m.content.is_none() && !is_test(&m.attrs) => {
                Some(m.ident.to_string())
            }
            _ => None,
        })
        .collect()
}

/// Every use of one top-level module by another, outside test code, from `root_file`.
fn uses_from(root_file: PathBuf, top: &[String]) -> BTreeMap<(String, String), PathBuf> {
    let mut edges = BTreeMap::new();
    let mut files = vec![(Vec::new(), root_file)];
    while let Some((module, file)) = files.pop() {
        let ast = source(&file);
        let mut uses = Uses {
            file: &file,
            mod_dir: module_dir(&file),
            module,
            top,
            edges: &mut edges,
            pending: Vec::new(),
        };
        uses.visit_file(&ast);
        files.extend(uses.pending);
    }
    edges
}

/// Every use of one top-level module by another, outside test code, with the first file that has
/// it.
fn uses() -> BTreeMap<(String, String), PathBuf> {
    uses_from(lib(), &top_modules())
}

/// GIVEN the top-level modules that lib.rs declares
/// WHEN each one is looked up in `LAYERS`
/// THEN each module has one layer, and each layer names a real module
#[test]
fn module_layers_should_name_each_top_level_module_once() {
    let top = top_modules();
    let names: Vec<&str> = LAYERS
        .iter()
        .flat_map(|layer| layer.iter().copied())
        .collect();
    let missing: Vec<&String> = top.iter().filter(|m| layer(m).is_none()).collect();
    let extra: Vec<&&str> = names
        .iter()
        .filter(|name| **name != "crate" && !top.iter().any(|m| m == *name))
        .collect();
    let twice: Vec<&&str> = names
        .iter()
        .enumerate()
        .filter(|(i, name)| names[..*i].contains(name))
        .map(|(_, name)| name)
        .collect();
    assert!(
        missing.is_empty() && extra.is_empty() && twice.is_empty(),
        "LAYERS should name each module of lib.rs once: missing {missing:?}, not a module \
         {extra:?}, twice {twice:?}"
    );
}

/// GIVEN every use of one top-level module by another, outside test code
/// WHEN each use is compared with the layers and the kept back edges
/// THEN no use goes to a later layer, except the kept ones
#[test]
fn modules_should_use_only_their_own_and_earlier_layers() {
    let edges = uses();
    let back: Vec<String> = edges
        .iter()
        .filter(|((user, used), _)| {
            layer(used) > layer(user) && !BACK_EDGES.iter().any(|(u, d, _)| u == user && d == used)
        })
        .map(|((user, used), file)| format!("{user} uses {used} in {}", file.display()))
        .collect();
    assert!(
        back.is_empty(),
        "a module should use only its own layer and earlier ones; move the item, or add a \
         BACK_EDGES entry with a reason:\n{}",
        back.join("\n")
    );
}

/// GIVEN every use of one top-level module by another, outside test code
/// WHEN each `BACK_EDGES` entry is looked up in those uses
/// THEN each entry names a use that the code still has
#[test]
fn back_edges_should_each_name_a_use_that_remains() {
    let edges = uses();
    let stale: Vec<String> = BACK_EDGES
        .iter()
        .filter(|(u, d, _)| !edges.contains_key(&((*u).to_owned(), (*d).to_owned())))
        .map(|(u, d, _)| format!("{u} -> {d}"))
        .collect();
    assert!(
        stale.is_empty(),
        "each BACK_EDGES entry should still be used; delete these: {stale:?}"
    );
}

/// The named fields of the struct at `path`, such as `check::Body`: the modules from `lib.rs`,
/// then the struct, at the top of its module's file.
fn field_count(path: &str) -> usize {
    let (modules, name) = path
        .rsplit_once("::")
        .unwrap_or_else(|| panic!("`{path}` should name a module and a struct"));
    let file = modules
        .split("::")
        .fold(lib(), |file, module| module_file(&file, module));
    source(&file)
        .items
        .iter()
        .find_map(|item| match item {
            syn::Item::Struct(s) if s.ident == name => Some(s.fields.len()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("{} should define struct `{name}`", file.display()))
}

/// Checks each row of `text` that says a struct holds "in N fields" against `count_of`.
fn check_register_field_counts_with(text: &str, count_of: impl Fn(&str) -> usize) -> Vec<String> {
    let mut wrong = Vec::new();
    for line in text.lines().filter(|line| line.starts_with('|')) {
        let Some((_, after)) = line.split_once(" in ") else {
            continue;
        };
        let Some((count, _)) = after.split_once(" fields") else {
            continue;
        };
        let Ok(count) = count.parse::<usize>() else {
            continue;
        };
        let place = line.split('|').nth(2).unwrap_or_default().trim();
        let path = place.trim_matches('`');
        let found = count_of(path);
        if found != count {
            wrong.push(format!(
                "`{path}`: the row says {count}, the struct has {found}"
            ));
        }
    }
    wrong
}

/// GIVEN each row of docs/register.md that says a struct holds "in N fields"
/// WHEN the struct that its Where cell names is read with `syn`
/// THEN the struct has N fields, so a new field updates the row in the same change
#[test]
fn register_field_counts_should_match_their_structs() {
    let register = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/register.md");
    let text = fs::read_to_string(&register).expect("docs/register.md should be readable");
    let wrong = check_register_field_counts_with(&text, field_count);
    assert!(
        wrong.is_empty(),
        "correct the field count in docs/register.md:\n{}",
        wrong.join("\n")
    );
}

/// GIVEN a synthetic register table with one matching count, one wrong count, and a
/// `check::Body` row
/// WHEN `check_register_field_counts_with` runs with a stub counter and with `field_count`
/// THEN it reports only the mismatched row and resolves `check::Body` through `field_count`
#[test]
fn register_field_counts_should_report_mismatched_struct_counts() {
    let text = "| `Foo` holds, in 4 fields, matching count | `mod::Foo` | Never |\n\
                | `Bar` holds, in 999 fields, wrong count | `mod::Bar` | Never |\n";
    let wrong = check_register_field_counts_with(text, |path| match path {
        "mod::Foo" => 4,
        "mod::Bar" => 7,
        other => panic!("unexpected struct path `{other}`"),
    });
    assert_eq!(wrong.len(), 1);
    assert!(wrong[0].contains("`mod::Bar`") && wrong[0].contains("999") && wrong[0].contains('7'));
    let live = check_register_field_counts_with(
        "| `Body` holds, in 0 fields | `check::Body` | Never |\n",
        field_count,
    );
    assert_eq!(live.len(), 1);
    assert!(live[0].contains("`check::Body`"));
}

/// Each package that `cargo tree` reaches through normal dependencies with `args`, on each target
/// that Sisu supports, with the features that it resolves to. A package of another target, such as
/// `windows-sys` under `stacker`, is never in a compiled program.
fn resolved_features(args: &[&str]) -> BTreeMap<String, String> {
    let out = Command::new(env!("CARGO"))
        .args(["tree", "--offline", "--locked", "--color", "never"])
        .args(["--target", "x86_64-unknown-linux-gnu"])
        .args(["--target", "aarch64-unknown-linux-gnu"])
        .args(["--target", "aarch64-apple-darwin"])
        .args(["-e", "normal"])
        .args(["--prefix", "none", "-f", "{p}|{f}"])
        .args(args)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("cargo should start");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "cargo tree failed: {stderr}");
    String::from_utf8(out.stdout)
        .expect("cargo tree should print UTF-8")
        .lines()
        .filter_map(|line| line.trim_end_matches(" (*)").split_once('|'))
        .map(|(package, features)| (package.to_string(), features.to_string()))
        .collect()
}

/// GIVEN the runtime packages, resolved alone and with the whole workspace
/// WHEN `cargo tree` prints the features of each package they reach
/// THEN each package has the same features both times
///
/// `make build` builds the runtime archives and `sisuc` in one cargo run, so a feature that
/// `sisuc` turns on in a package they share reaches each compiled program. The tests build the
/// archives alone (`scripts/build-runtime.sh`), so no other test sees it.
#[test]
fn runtime_archives_should_get_no_feature_from_the_compiler() {
    let alone = resolved_features(&["-p", "sisu-runtime-mimalloc", "-p", "sisu-runtime-system"]);
    let workspace = resolved_features(&["--workspace"]);
    for (package, features) in &alone {
        assert_eq!(workspace.get(package), Some(features), "{package}");
    }
}

/// The functions of a file that name `optimize`, by name, once for each use. A use is a call, a
/// function pointer, or either one in the arguments of a macro such as `assert!`. The visitor keeps
/// the name of the function it is in.
#[derive(Default)]
struct OptimizeCalls {
    inside: Vec<String>,
    callers: Vec<String>,
}

impl<'ast> Visit<'ast> for OptimizeCalls {
    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        self.inside.push(item.sig.ident.to_string());
        visit::visit_item_fn(self, item);
        self.inside.pop();
    }

    fn visit_expr_path(&mut self, path: &'ast syn::ExprPath) {
        if path
            .path
            .segments
            .last()
            .is_some_and(|s| s.ident == "optimize")
        {
            self.callers
                .push(self.inside.last().cloned().unwrap_or_default());
        }
        visit::visit_expr_path(self, path);
    }

    // `syn` keeps the body of a macro as tokens, so the default visitor does not see a call in
    // `assert!(optimize(..).is_ok())`. A body that is not a list of expressions is not read.
    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        let parser = syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated;
        if let Ok(args) = mac.parse_body_with(parser) {
            for arg in &args {
                self.visit_expr(arg);
            }
        }
        visit::visit_macro(self, mac);
    }
}

/// The functions of `file` that name `optimize`, once for each use.
fn optimize_callers(file: &syn::File) -> Vec<String> {
    let mut calls = OptimizeCalls::default();
    calls.visit_file(file);
    calls.callers
}

/// GIVEN the codegen tests in `src/codegen/tests.rs`, which build a module at an `OptLevel`
/// WHEN each use of `optimize` is looked up in the syntax tree
/// THEN only `optimized_after` uses it, which builds and optimizes at one `level`. Codegen
/// writes different IR at each level, so a module built at `-O0` and optimized at `-O2` is IR that
/// `sisu -O2` never makes. A walk of the syntax tree stands in for an API that hides `optimize`:
/// `tests.rs` reads it through `use super::*`, and a glob import cannot be hidden. The walk does
/// not see `optimize` under another name, or a direct call of `run_passes`.
#[test]
fn codegen_tests_should_call_optimize_only_in_optimized_after() {
    let ast = source(&sisuc_src().join("codegen/tests.rs"));
    assert_eq!(
        optimize_callers(&ast),
        ["optimized_after"],
        "build each module that a test optimizes with `optimized_at` or `optimized_after`"
    );
}

/// GIVEN tests that use `optimize` in a call, in a function pointer, and in the arguments of
/// `assert!` and of `assert_eq!` inside a closure
/// WHEN the guard looks up each use of `optimize`
/// THEN it finds each one in the function that holds it
#[test]
fn the_optimize_guard_should_find_each_use_of_optimize() {
    let file = syn::parse_file(
        "fn call() { optimize(&m, &t, level, None).expect(\"ok\"); }
         fn pointer() { let f = optimize; }
         fn in_assert() { assert!(optimize(&m, &t, level, None).is_ok()); }
         fn in_closure() { let g = || assert_eq!(super::optimize(&m, &t, level, None), Ok(())); }
         fn clean() { optimized_at(&c, \"fn main() {}\", level); }",
    )
    .expect("the probe should parse");
    assert_eq!(
        optimize_callers(&file),
        ["call", "pointer", "in_assert", "in_closure"]
    );
}

fn collect_mod_files(items: &[syn::Item], dir: &Path, stack: &mut Vec<PathBuf>) {
    for item in items {
        let syn::Item::Mod(m) = item else {
            continue;
        };
        if is_test(&m.attrs) {
            continue;
        }
        let name = m.ident.to_string();
        match &m.content {
            Some((_, inner)) => collect_mod_files(inner, &dir.join(&name), stack),
            None => stack.push(module_file_in(dir, &name)),
        }
    }
}

/// The non-test module files reachable from `seeds`, as `/`-joined paths relative to `root`
/// paired with their parsed syntax trees.
fn non_test_files(root: &Path, seeds: &[PathBuf]) -> Vec<(String, syn::File)> {
    let mut files = Vec::new();
    let mut seen = BTreeSet::new();
    let mut stack = seeds.to_vec();
    while let Some(path) = stack.pop() {
        if !seen.insert(path.clone()) {
            continue;
        }
        let ast = source(&path);
        collect_mod_files(&ast.items, &module_dir(&path), &mut stack);
        let relative = path
            .strip_prefix(root)
            .expect("a file under `src` should have a path under `src`")
            .to_string_lossy()
            .replace('\\', "/");
        files.push((relative, ast));
    }
    files
}

fn item_attrs(item: &syn::Item) -> Option<&[syn::Attribute]> {
    match item {
        syn::Item::Const(i) => Some(&i.attrs),
        syn::Item::Enum(i) => Some(&i.attrs),
        syn::Item::Fn(i) => Some(&i.attrs),
        syn::Item::ForeignMod(i) => Some(&i.attrs),
        syn::Item::Impl(i) => Some(&i.attrs),
        syn::Item::Macro(i) => Some(&i.attrs),
        syn::Item::Mod(i) => Some(&i.attrs),
        syn::Item::Static(i) => Some(&i.attrs),
        syn::Item::Struct(i) => Some(&i.attrs),
        syn::Item::Trait(i) => Some(&i.attrs),
        syn::Item::TraitAlias(i) => Some(&i.attrs),
        syn::Item::Type(i) => Some(&i.attrs),
        syn::Item::Union(i) => Some(&i.attrs),
        syn::Item::Use(i) => Some(&i.attrs),
        _ => None,
    }
}

fn impl_item_attrs(item: &syn::ImplItem) -> Option<&[syn::Attribute]> {
    match item {
        syn::ImplItem::Const(i) => Some(&i.attrs),
        syn::ImplItem::Fn(i) => Some(&i.attrs),
        syn::ImplItem::Macro(i) => Some(&i.attrs),
        syn::ImplItem::Type(i) => Some(&i.attrs),
        _ => None,
    }
}

fn trait_item_attrs(item: &syn::TraitItem) -> Option<&[syn::Attribute]> {
    match item {
        syn::TraitItem::Const(i) => Some(&i.attrs),
        syn::TraitItem::Fn(i) => Some(&i.attrs),
        syn::TraitItem::Macro(i) => Some(&i.attrs),
        syn::TraitItem::Type(i) => Some(&i.attrs),
        _ => None,
    }
}

fn stmt_attrs(stmt: &syn::Stmt) -> Option<&[syn::Attribute]> {
    match stmt {
        syn::Stmt::Local(local) => Some(&local.attrs),
        syn::Stmt::Macro(mac) => Some(&mac.attrs),
        syn::Stmt::Item(item) => item_attrs(item),
        syn::Stmt::Expr(expr, _) => expr_attrs(expr),
    }
}

fn expr_attrs(expr: &syn::Expr) -> Option<&[syn::Attribute]> {
    match expr {
        syn::Expr::Block(e) => Some(&e.attrs),
        syn::Expr::Call(e) => Some(&e.attrs),
        syn::Expr::Closure(e) => Some(&e.attrs),
        syn::Expr::If(e) => Some(&e.attrs),
        syn::Expr::Let(e) => Some(&e.attrs),
        syn::Expr::Loop(e) => Some(&e.attrs),
        syn::Expr::Macro(e) => Some(&e.attrs),
        syn::Expr::Match(e) => Some(&e.attrs),
        syn::Expr::MethodCall(e) => Some(&e.attrs),
        syn::Expr::Path(e) => Some(&e.attrs),
        syn::Expr::Return(e) => Some(&e.attrs),
        syn::Expr::Struct(e) => Some(&e.attrs),
        syn::Expr::While(e) => Some(&e.attrs),
        _ => None,
    }
}

const WRITE_BACK_UNREACHABLE: &str = "the checker's write_back should leave no inference variable";

fn is_write_back_unreachable(expr: &syn::Expr) -> bool {
    let mac = match expr {
        syn::Expr::Macro(m) => &m.mac,
        syn::Expr::Block(block) if block.block.stmts.len() == 1 => match &block.block.stmts[0] {
            syn::Stmt::Expr(syn::Expr::Macro(m), None) => &m.mac,
            syn::Stmt::Macro(m) => &m.mac,
            _ => return false,
        },
        _ => return false,
    };
    if mac
        .path
        .segments
        .last()
        .is_none_or(|seg| seg.ident != "unreachable")
    {
        return false;
    }
    let parser = syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated;
    let Ok(args) = mac.parse_body_with(parser) else {
        return false;
    };
    matches!(
        args.first(),
        Some(syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(text),
            ..
        })) if text.value().contains(WRITE_BACK_UNREACHABLE)
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TokenSep {
    None,
    ColonColon,
    Dot,
}

#[derive(Default)]
struct InferMatches {
    aliases: Vec<String>,
    infer_aliases: Vec<String>,
    count: usize,
}

impl InferMatches {
    fn is_type_kind_infer(&self, path: &syn::Path) -> bool {
        if path.segments.len() == 1 {
            let ident = &path.segments[0].ident;
            return self
                .infer_aliases
                .iter()
                .any(|alias| ident == alias.as_str());
        }
        let mut rev = path.segments.iter().rev();
        let Some(last) = rev.next() else {
            return false;
        };
        if last.ident != "Infer" {
            return false;
        }
        let Some(owner) = rev.next() else {
            return false;
        };
        let is_ast = rev.next().is_some_and(|prev| prev.ident == "ast");
        let owner = &owner.ident;
        !is_ast && (owner == "TypeKind" || self.aliases.iter().any(|a| owner == a.as_str()))
    }

    fn record_path(&mut self, path: &syn::Path) {
        if self.is_type_kind_infer(path) {
            self.count += 1;
        }
    }

    fn count_macro_tokens(&mut self, input: syn::parse::ParseStream<'_>) -> syn::Result<()> {
        let mut prev2: Option<syn::Ident> = None;
        let mut prev1: Option<syn::Ident> = None;
        let mut after_sep = TokenSep::None;
        while !input.is_empty() {
            if input.peek(syn::token::Paren) {
                let inner;
                syn::parenthesized!(inner in input);
                self.count_macro_tokens(&inner)?;
                prev2 = None;
                prev1 = None;
                after_sep = TokenSep::None;
            } else if input.peek(syn::token::Brace) {
                let inner;
                syn::braced!(inner in input);
                self.count_macro_tokens(&inner)?;
                prev2 = None;
                prev1 = None;
                after_sep = TokenSep::None;
            } else if input.peek(syn::token::Bracket) {
                let inner;
                syn::bracketed!(inner in input);
                self.count_macro_tokens(&inner)?;
                prev2 = None;
                prev1 = None;
                after_sep = TokenSep::None;
            } else if input.peek(syn::Token![::]) {
                let _: syn::Token![::] = input.parse()?;
                after_sep = TokenSep::ColonColon;
            } else if input.peek(syn::Token![.]) {
                let _: syn::Token![.] = input.parse()?;
                prev2 = None;
                prev1 = None;
                after_sep = TokenSep::Dot;
            } else if input.peek(syn::Ident) {
                let ident: syn::Ident = input.parse()?;
                match after_sep {
                    TokenSep::ColonColon => {
                        let is_owner = prev1.as_ref().is_some_and(|owner| {
                            owner == "TypeKind" || self.aliases.iter().any(|a| owner == a.as_str())
                        });
                        if ident == "Infer"
                            && is_owner
                            && prev2.as_ref().is_none_or(|prev| prev != "ast")
                        {
                            self.count += 1;
                        }
                        prev2 = prev1.take();
                        prev1 = Some(ident);
                    }
                    TokenSep::Dot => {
                        prev2 = None;
                        prev1 = Some(ident);
                    }
                    TokenSep::None => {
                        if !input.peek(syn::Token![::])
                            && self
                                .infer_aliases
                                .iter()
                                .any(|alias| ident == alias.as_str())
                        {
                            self.count += 1;
                        }
                        prev2 = None;
                        prev1 = Some(ident);
                    }
                }
                after_sep = TokenSep::None;
            } else {
                input.step(|cursor| {
                    cursor
                        .token_tree()
                        .map(|(_, rest)| ((), rest))
                        .ok_or_else(|| cursor.error("unexpected end of macro tokens"))
                })?;
                prev2 = None;
                prev1 = None;
                after_sep = TokenSep::None;
            }
        }
        Ok(())
    }
}

impl<'ast> Visit<'ast> for InferMatches {
    fn visit_file(&mut self, file: &'ast syn::File) {
        let saved_aliases = self.aliases.len();
        let saved_infer = self.infer_aliases.len();
        precollect_scope_aliases(
            file.items
                .iter()
                .filter(|item| !item_attrs(item).is_some_and(is_test)),
            &mut self.aliases,
            Some(&mut self.infer_aliases),
            None,
        );
        visit::visit_file(self, file);
        self.aliases.truncate(saved_aliases);
        self.infer_aliases.truncate(saved_infer);
    }

    fn visit_item(&mut self, item: &'ast syn::Item) {
        if !item_attrs(item).is_some_and(is_test) {
            visit::visit_item(self, item);
        }
    }

    fn visit_impl_item(&mut self, item: &'ast syn::ImplItem) {
        if !impl_item_attrs(item).is_some_and(is_test) {
            visit::visit_impl_item(self, item);
        }
    }

    fn visit_trait_item(&mut self, item: &'ast syn::TraitItem) {
        if !trait_item_attrs(item).is_some_and(is_test) {
            visit::visit_trait_item(self, item);
        }
    }

    fn visit_field(&mut self, field: &'ast syn::Field) {
        if !is_test(&field.attrs) {
            visit::visit_field(self, field);
        }
    }

    fn visit_stmt(&mut self, stmt: &'ast syn::Stmt) {
        if !stmt_attrs(stmt).is_some_and(is_test) {
            visit::visit_stmt(self, stmt);
        }
    }

    fn visit_expr(&mut self, expr: &'ast syn::Expr) {
        if !expr_attrs(expr).is_some_and(is_test) {
            visit::visit_expr(self, expr);
        }
    }

    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        let saved_aliases = self.aliases.len();
        let saved_infer = self.infer_aliases.len();
        if let Some((_, items)) = &item.content {
            precollect_scope_aliases(
                items
                    .iter()
                    .filter(|item| !item_attrs(item).is_some_and(is_test)),
                &mut self.aliases,
                Some(&mut self.infer_aliases),
                None,
            );
        }
        visit::visit_item_mod(self, item);
        self.aliases.truncate(saved_aliases);
        self.infer_aliases.truncate(saved_infer);
    }

    fn visit_block(&mut self, block: &'ast syn::Block) {
        let saved_aliases = self.aliases.len();
        let saved_infer = self.infer_aliases.len();
        precollect_scope_aliases(
            block.stmts.iter().filter_map(|stmt| match stmt {
                syn::Stmt::Item(item) if !item_attrs(item).is_some_and(is_test) => Some(item),
                _ => None,
            }),
            &mut self.aliases,
            Some(&mut self.infer_aliases),
            None,
        );
        visit::visit_block(self, block);
        self.aliases.truncate(saved_aliases);
        self.infer_aliases.truncate(saved_infer);
    }

    fn visit_item_use(&mut self, _: &'ast syn::ItemUse) {}

    fn visit_arm(&mut self, arm: &'ast syn::Arm) {
        if is_test(&arm.attrs)
            || (is_write_back_unreachable(&arm.body) && !matches!(arm.pat, syn::Pat::Guard(_)))
        {
            return;
        }
        visit::visit_arm(self, arm);
    }

    fn visit_expr_path(&mut self, expr: &'ast syn::ExprPath) {
        self.record_path(&expr.path);
        visit::visit_expr_path(self, expr);
    }

    fn visit_pat_tuple_struct(&mut self, pat: &'ast syn::PatTupleStruct) {
        self.record_path(&pat.path);
        visit::visit_pat_tuple_struct(self, pat);
    }

    fn visit_pat_struct(&mut self, pat: &'ast syn::PatStruct) {
        self.record_path(&pat.path);
        visit::visit_pat_struct(self, pat);
    }

    fn visit_expr_struct(&mut self, expr: &'ast syn::ExprStruct) {
        self.record_path(&expr.path);
        visit::visit_expr_struct(self, expr);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        syn::parse::Parser::parse2(
            |input: syn::parse::ParseStream<'_>| self.count_macro_tokens(input),
            mac.tokens.clone(),
        )
        .expect("macro tokens should parse as token trees");
        visit::visit_macro(self, mac);
    }
}

/// Counts `TypeKind::Infer` uses in non-test syntax items of `file`, excluding `write_back`
/// `unreachable!` arms.
fn count_infer_matches(file: &syn::File) -> usize {
    let mut visitor = InferMatches::default();
    visitor.visit_file(file);
    visitor.count
}

/// The non-test files of `src/` outside `check/infer.rs` and `check/infer/` that use
/// `TypeKind::Infer` in code, with how many times each file uses it.
fn infer_matches() -> BTreeMap<String, usize> {
    let root = sisuc_src();
    let mut found = BTreeMap::new();
    for (file, parsed) in non_test_files(&root, &[lib(), root.join("main.rs")]) {
        if file == "check/infer.rs" || file.starts_with("check/infer/") {
            continue;
        }
        let count = count_infer_matches(&parsed);
        if count > 0 {
            found.insert(file, count);
        }
    }
    found
}

fn check_infer_matches(found: &BTreeMap<String, usize>, allowed: &[(&str, usize)]) -> Vec<String> {
    let mut wrong = Vec::new();
    let mut files: Vec<&str> = found.keys().map(String::as_str).collect();
    files.extend(allowed.iter().map(|&(file, _)| file));
    files.sort_unstable();
    files.dedup();
    for file in files {
        let limit = allowed
            .iter()
            .find_map(|&(name, n)| (name == file).then_some(n))
            .unwrap_or(0);
        let now = found.get(file).copied().unwrap_or(0);
        if now > limit {
            wrong.push(format!(
                "`{file}` has {now} `TypeKind::Infer`, the row says {limit}: resolve a body type \
                 in `resolve_local` or `close`, or use `check::infer::nominal` inside `check/` to \
                 match a nominal head, instead of matching it here"
            ));
        } else if now == 0 {
            wrong.push(format!("`{file}` has no `TypeKind::Infer`: remove its row"));
        } else if now < limit {
            wrong.push(format!(
                "`{file}` has {now} `TypeKind::Infer`, the row says {limit}: lower the row"
            ));
        }
    }
    wrong
}

/// GIVEN the count of `TypeKind::Infer` in each non-test file of `src/` outside `check/infer.rs`
/// and `check/infer/`
/// WHEN the files are counted with `syn`
/// THEN no file has more of them than its row says, and a file with fewer lowers its row
#[test]
fn infer_matches_should_not_grow() {
    const ALLOWED: &[(&str, usize)] = &[
        ("check/array.rs", 1),
        ("check/branch.rs", 1),
        ("check/cycle.rs", 1),
        ("check/expr.rs", 1),
        ("check/generic.rs", 18),
        ("check/join.rs", 3),
        ("check/join/join_report.rs", 2),
        ("check/operator.rs", 3),
        ("conformance.rs", 4),
        ("payload_limit.rs", 1),
        ("tir.rs", 2),
        ("types.rs", 5),
    ];
    let found = infer_matches();
    let wrong = check_infer_matches(&found, ALLOWED);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Which IR enum a wildcard-match ratchet scans.
#[derive(Clone, Copy, PartialEq, Eq)]
enum WildcardTarget {
    TypeKind,
    TirExprKind,
    MirProjection,
    MirTerminator,
}

impl WildcardTarget {
    fn enum_name(self) -> &'static str {
        match self {
            Self::TypeKind => "TypeKind",
            Self::TirExprKind => "ExprKind",
            Self::MirProjection => "Projection",
            Self::MirTerminator => "Terminator",
        }
    }

    fn home_module(self) -> &'static str {
        match self {
            Self::TypeKind | Self::TirExprKind => "tir",
            Self::MirProjection | Self::MirTerminator => "mir",
        }
    }

    fn other_module(self) -> Option<&'static str> {
        match self {
            Self::TypeKind | Self::TirExprKind => Some("ast"),
            Self::MirProjection | Self::MirTerminator => None,
        }
    }

    fn requires_explicit_import(self) -> bool {
        matches!(self, Self::TirExprKind)
    }

    fn qualified_name(self) -> &'static str {
        match self {
            Self::TypeKind => "TypeKind",
            Self::TirExprKind => "tir::ExprKind",
            Self::MirProjection => "mir::Projection",
            Self::MirTerminator => "mir::Terminator",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EnumOrigin {
    Target,
    Other,
    Unresolved,
}

#[derive(Clone, PartialEq, Eq)]
enum ModOrigin {
    Crate(Vec<String>),
    External,
}

#[derive(Clone, Default, PartialEq, Eq)]
struct ScopeBindings {
    enums: BTreeMap<String, EnumOrigin>,
    mods: BTreeMap<String, ModOrigin>,
}

type ModExports = BTreeMap<Vec<String>, ScopeBindings>;

fn file_module_path(rel_path: &str) -> Vec<String> {
    let trimmed = rel_path.strip_suffix(".rs").unwrap_or(rel_path);
    let mut parts: Vec<String> = trimmed.split('/').map(str::to_owned).collect();
    if matches!(
        parts.last().map(String::as_str),
        Some("lib" | "main" | "mod")
    ) {
        parts.pop();
    }
    parts
}

fn initial_module_scope(target: WildcardTarget, mod_path: &[String]) -> ScopeBindings {
    let mut scope = ScopeBindings::default();
    if mod_path.first().map(String::as_str) == Some(target.home_module()) {
        scope
            .enums
            .insert(target.enum_name().to_owned(), EnumOrigin::Target);
    } else if target
        .other_module()
        .is_some_and(|other| mod_path.first().map(String::as_str) == Some(other))
    {
        scope
            .enums
            .insert(target.enum_name().to_owned(), EnumOrigin::Other);
    }
    scope
}

fn collect_module_items<'a>(
    mod_path: &[String],
    items: &'a [syn::Item],
    out: &mut BTreeMap<Vec<String>, Vec<&'a syn::Item>>,
) {
    let mut here = Vec::new();
    let mut children = Vec::new();
    for item in items {
        if item_attrs(item).is_some_and(is_test) {
            continue;
        }
        here.push(item);
        if let syn::Item::Mod(m) = item
            && let Some((_, inner)) = &m.content
        {
            let mut child = mod_path.to_vec();
            child.push(m.ident.to_string());
            children.push((child, inner.as_slice()));
        }
    }
    out.entry(mod_path.to_vec()).or_default().extend(here);
    for (child, inner) in children {
        collect_module_items(&child, inner, out);
    }
}

fn resolve_module_path(
    segs: &[String],
    mod_path: &[String],
    scope: &ScopeBindings,
    mod_exports: &ModExports,
) -> Option<ModOrigin> {
    let Some((first, tail)) = segs.split_first() else {
        return Some(ModOrigin::Crate(mod_path.to_vec()));
    };
    let (mut at, rest) = match first.as_str() {
        "crate" => (Vec::new(), tail),
        "self" => (mod_path.to_vec(), tail),
        "super" => {
            let mut at = mod_path.to_vec();
            let mut rest = segs;
            while rest.first().is_some_and(|s| s == "super") {
                at.pop()?;
                rest = &rest[1..];
            }
            (at, rest)
        }
        _ => match scope.mods.get(first) {
            Some(ModOrigin::Crate(m)) => (m.clone(), tail),
            Some(ModOrigin::External) => return Some(ModOrigin::External),
            None => {
                let mut child = mod_path.to_vec();
                child.push(first.clone());
                if mod_exports.contains_key(&child) {
                    (child, tail)
                } else {
                    return Some(ModOrigin::External);
                }
            }
        },
    };
    for seg in rest {
        match seg.as_str() {
            "self" => {}
            "super" => {
                at.pop()?;
            }
            _ => {
                if let Some(bound) = mod_exports.get(&at).and_then(|e| e.mods.get(seg)) {
                    match bound {
                        ModOrigin::Crate(m) => at = m.clone(),
                        ModOrigin::External => return Some(ModOrigin::External),
                    }
                } else {
                    at.push(seg.clone());
                }
            }
        }
    }
    Some(ModOrigin::Crate(at))
}

struct UseContext<'a> {
    target: WildcardTarget,
    mod_path: &'a [String],
    mod_exports: &'a ModExports,
    read_scope: &'a ScopeBindings,
    write_scope: &'a mut ScopeBindings,
    saw_unqualified: Option<&'a mut bool>,
    unresolved: Option<&'a mut Vec<String>>,
}

impl UseContext<'_> {
    fn resolve_enum_in_prefix(&self, prefix: &[String], ident: &str) -> Option<EnumOrigin> {
        let is_target_name = ident == self.target.enum_name();
        let fallback_target = (!self.target.requires_explicit_import() && is_target_name)
            .then_some(EnumOrigin::Target);
        if prefix.is_empty() {
            return self
                .read_scope
                .enums
                .get(ident)
                .copied()
                .or(fallback_target);
        }
        let ModOrigin::Crate(m) =
            resolve_module_path(prefix, self.mod_path, self.read_scope, self.mod_exports)?
        else {
            return fallback_target;
        };
        if let Some(&origin) = self.mod_exports.get(&m).and_then(|e| e.enums.get(ident)) {
            return Some(origin);
        }
        if is_target_name {
            if m == [self.target.home_module()] {
                return Some(EnumOrigin::Target);
            }
            if self.target.other_module().is_some_and(|other| m == [other]) {
                return Some(EnumOrigin::Other);
            }
        }
        fallback_target
    }

    fn record_unresolved(&mut self, path: String) {
        if let Some(unresolved) = self.unresolved.as_deref_mut()
            && !unresolved.contains(&path)
        {
            unresolved.push(path);
        }
    }

    fn handle_enum_import(&mut self, prefix: &[String], ident: &str, alias: &str) {
        let origin = self.resolve_enum_in_prefix(prefix, ident);
        match origin {
            Some(EnumOrigin::Target) => {
                self.write_scope
                    .enums
                    .insert(alias.to_owned(), EnumOrigin::Target);
            }
            Some(EnumOrigin::Other) => {
                self.write_scope
                    .enums
                    .insert(alias.to_owned(), EnumOrigin::Other);
            }
            Some(EnumOrigin::Unresolved) | None => {
                self.write_scope
                    .enums
                    .insert(alias.to_owned(), EnumOrigin::Unresolved);
                if self.target.requires_explicit_import() {
                    let display = if prefix.is_empty() {
                        ident.to_owned()
                    } else {
                        format!("{}::{ident}", prefix.join("::"))
                    };
                    self.record_unresolved(display);
                }
            }
        }
    }

    fn handle_variant_import(&mut self, enum_parent: &[String], enum_ident: &str) {
        let origin = self.resolve_enum_in_prefix(enum_parent, enum_ident);
        match origin {
            Some(EnumOrigin::Target) => {
                if let Some(flag) = self.saw_unqualified.as_deref_mut() {
                    *flag = true;
                }
            }
            Some(EnumOrigin::Other) => {}
            Some(EnumOrigin::Unresolved) | None => {
                if self.target.requires_explicit_import() {
                    let display = if enum_parent.is_empty() {
                        enum_ident.to_owned()
                    } else {
                        format!("{}::{enum_ident}", enum_parent.join("::"))
                    };
                    self.record_unresolved(display);
                } else if let Some(flag) = self.saw_unqualified.as_deref_mut() {
                    *flag = true;
                }
            }
        }
    }

    fn handle_other_name(&mut self, prefix: &[String], ident: &str, alias: &str) {
        if prefix.is_empty() {
            if let Some(&origin) = self.read_scope.enums.get(ident) {
                self.write_scope.enums.insert(alias.to_owned(), origin);
            } else if let Some(m) = self.read_scope.mods.get(ident).cloned() {
                self.write_scope.mods.insert(alias.to_owned(), m);
            } else if let Some(ModOrigin::Crate(m)) = resolve_module_path(
                &[ident.to_owned()],
                self.mod_path,
                self.read_scope,
                self.mod_exports,
            ) {
                self.write_scope
                    .mods
                    .insert(alias.to_owned(), ModOrigin::Crate(m));
            }
            return;
        }
        let Some(ModOrigin::Crate(m)) =
            resolve_module_path(prefix, self.mod_path, self.read_scope, self.mod_exports)
        else {
            return;
        };
        if let Some(exports) = self.mod_exports.get(&m) {
            if let Some(&origin) = exports.enums.get(ident) {
                self.write_scope.enums.insert(alias.to_owned(), origin);
                return;
            }
            if let Some(sub_m) = exports.mods.get(ident) {
                self.write_scope
                    .mods
                    .insert(alias.to_owned(), sub_m.clone());
                return;
            }
        }
        let mut sub = m;
        sub.push(ident.to_owned());
        if self.mod_exports.contains_key(&sub) {
            self.write_scope
                .mods
                .insert(alias.to_owned(), ModOrigin::Crate(sub));
        }
    }

    fn prefix_enum<'p>(&self, prefix: &'p [String]) -> Option<(&'p [String], &'p str)> {
        let (last, parent) = prefix.split_last()?;
        if last == self.target.enum_name()
            || self.resolve_enum_in_prefix(parent, last) == Some(EnumOrigin::Target)
        {
            Some((parent, last))
        } else {
            None
        }
    }

    fn apply_use_leaf(&mut self, prefix: &[String], ident: &str, alias: Option<&str>) {
        if ident == "self" {
            if let Some((parent, last)) = self.prefix_enum(prefix) {
                self.handle_enum_import(parent, last, alias.unwrap_or(last));
            } else if let Some(bound_name) = alias.or_else(|| prefix.last().map(String::as_str))
                && let Some(ModOrigin::Crate(m)) =
                    resolve_module_path(prefix, self.mod_path, self.read_scope, self.mod_exports)
            {
                self.write_scope
                    .mods
                    .insert(bound_name.to_owned(), ModOrigin::Crate(m));
            }
        } else if let Some((parent, last)) = self.prefix_enum(prefix) {
            self.handle_variant_import(parent, last);
        } else {
            let bound = alias.unwrap_or(ident);
            if ident == self.target.enum_name() {
                self.handle_enum_import(prefix, ident, bound);
            } else {
                self.handle_other_name(prefix, ident, bound);
            }
        }
    }

    fn apply_use_tree(&mut self, prefix: &mut Vec<String>, tree: &syn::UseTree, pass: UsePass) {
        match tree {
            syn::UseTree::Path(path) => {
                prefix.push(path.ident.to_string());
                self.apply_use_tree(prefix, &path.tree, pass);
                prefix.pop();
            }
            syn::UseTree::Group(group) => {
                for item in &group.items {
                    self.apply_use_tree(prefix, item, pass);
                }
            }
            syn::UseTree::Name(name) if pass == UsePass::Explicit => {
                self.apply_use_leaf(prefix, &name.ident.to_string(), None);
            }
            syn::UseTree::Rename(rename) if pass == UsePass::Explicit => {
                self.apply_use_leaf(
                    prefix,
                    &rename.ident.to_string(),
                    Some(&rename.rename.to_string()),
                );
            }
            syn::UseTree::Glob(_) if pass == UsePass::ModuleGlobs => {
                if self.prefix_enum(prefix).is_none()
                    && let Some(ModOrigin::Crate(m)) = resolve_module_path(
                        prefix,
                        self.mod_path,
                        self.read_scope,
                        self.mod_exports,
                    )
                    && let Some(exports) = self.mod_exports.get(&m)
                {
                    for (k, v) in &exports.enums {
                        self.write_scope.enums.insert(k.clone(), *v);
                    }
                    for (k, v) in &exports.mods {
                        self.write_scope.mods.insert(k.clone(), v.clone());
                    }
                }
            }
            syn::UseTree::Glob(_) if pass == UsePass::VariantGlobs => {
                if let Some((parent, last)) = self.prefix_enum(prefix) {
                    self.handle_variant_import(parent, last);
                }
            }
            syn::UseTree::Name(_) | syn::UseTree::Rename(_) | syn::UseTree::Glob(_) => {}
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UsePass {
    ModuleGlobs,
    Explicit,
    VariantGlobs,
}

fn resolve_type_enum_origin(
    target: WildcardTarget,
    segs: &[String],
    mod_path: &[String],
    scope: &ScopeBindings,
    mod_exports: &ModExports,
) -> Option<EnumOrigin> {
    let (mod_segs, enum_ident) = match segs {
        [] => return None,
        [ident] => {
            return match scope.enums.get(ident).copied() {
                Some(origin) => Some(origin),
                None if !target.requires_explicit_import() && ident == target.enum_name() => {
                    Some(EnumOrigin::Target)
                }
                _ => None,
            };
        }
        [rest @ .., ident] => (rest, ident),
    };
    if let Some(ModOrigin::Crate(m)) = resolve_module_path(mod_segs, mod_path, scope, mod_exports) {
        if let Some(&origin) = mod_exports.get(&m).and_then(|e| e.enums.get(enum_ident)) {
            return Some(origin);
        }
        if enum_ident == target.enum_name() {
            if m == [target.home_module()] {
                return Some(EnumOrigin::Target);
            }
            if target.other_module().is_some_and(|other| m == [other]) {
                return Some(EnumOrigin::Other);
            }
        }
    }
    if enum_ident == target.enum_name()
        && ((mod_segs.len() == 1
            && mod_segs[0] == target.home_module()
            && !scope.mods.contains_key(target.home_module()))
            || (mod_segs.len() == 2
                && mod_segs[0] == "crate"
                && mod_segs[1] == target.home_module()))
    {
        return Some(EnumOrigin::Target);
    }
    None
}

fn resolve_syn_type_origin(
    target: WildcardTarget,
    ty: &syn::Type,
    mod_path: &[String],
    scope: &ScopeBindings,
    mod_exports: &ModExports,
) -> Option<EnumOrigin> {
    let syn::Type::Path(tp) = ty else {
        return None;
    };
    if tp.qself.is_some() {
        return None;
    }
    let segs: Vec<String> = tp
        .path
        .segments
        .iter()
        .map(|seg| seg.ident.to_string())
        .collect();
    resolve_type_enum_origin(target, &segs, mod_path, scope, mod_exports)
}

#[expect(
    clippy::too_many_arguments,
    reason = "splitting read_scope from write_scope keeps each pass pure; grouping into a context struct adds boilerplate for one helper"
)]
fn apply_scope_items<'a>(
    target: WildcardTarget,
    mod_path: &[String],
    items: impl Iterator<Item = &'a syn::Item> + Clone,
    mod_exports: &ModExports,
    read_scope: &ScopeBindings,
    write_scope: &mut ScopeBindings,
    saw_unqualified: Option<&mut bool>,
    unresolved: Option<&mut Vec<String>>,
) {
    let mut use_ctx = UseContext {
        target,
        mod_path,
        mod_exports,
        read_scope,
        write_scope,
        saw_unqualified,
        unresolved,
    };
    for pass in [
        UsePass::ModuleGlobs,
        UsePass::Explicit,
        UsePass::VariantGlobs,
    ] {
        for item in items.clone() {
            if let syn::Item::Use(item_use) = item {
                use_ctx.apply_use_tree(&mut Vec::new(), &item_use.tree, pass);
            }
        }
    }
    for item in items {
        if let syn::Item::Type(item_type) = item {
            let name = item_type.ident.to_string();
            match resolve_syn_type_origin(
                target,
                &item_type.ty,
                mod_path,
                use_ctx.read_scope,
                mod_exports,
            ) {
                Some(origin) => {
                    use_ctx.write_scope.enums.insert(name, origin);
                }
                None if use_ctx.write_scope.enums.contains_key(&name) => {
                    use_ctx.write_scope.enums.insert(name, EnumOrigin::Other);
                }
                None => {}
            }
        }
    }
}

fn converge_scope_items<'a>(
    target: WildcardTarget,
    mod_path: &[String],
    items: &(impl Iterator<Item = &'a syn::Item> + Clone),
    mod_exports: &ModExports,
    scope: &mut ScopeBindings,
) {
    let base = scope.clone();
    let max_passes = items.clone().count() + 2;
    for _ in 0..max_passes {
        let mut next = base.clone();
        apply_scope_items(
            target,
            mod_path,
            items.clone(),
            mod_exports,
            &*scope,
            &mut next,
            None,
            None,
        );
        if next == *scope {
            break;
        }
        *scope = next;
    }
}

fn build_mod_exports(target: WildcardTarget, files: &[(&str, &syn::File)]) -> ModExports {
    let mut mod_items: BTreeMap<Vec<String>, Vec<&syn::Item>> = BTreeMap::new();
    for &(file, parsed) in files {
        let mod_path = file_module_path(file);
        collect_module_items(&mod_path, &parsed.items, &mut mod_items);
    }
    let mut exports = ModExports::new();
    let home = vec![target.home_module().to_owned()];
    exports
        .entry(home)
        .or_default()
        .enums
        .insert(target.enum_name().to_owned(), EnumOrigin::Target);
    if let Some(other) = target.other_module() {
        exports
            .entry(vec![other.to_owned()])
            .or_default()
            .enums
            .insert(target.enum_name().to_owned(), EnumOrigin::Other);
    }
    for mod_path in mod_items.keys() {
        exports
            .entry(mod_path.clone())
            .or_insert_with(|| initial_module_scope(target, mod_path));
    }
    let max_passes = mod_items.len() + 4;
    for _ in 0..max_passes {
        let mut changed = false;
        let snapshot = exports.clone();
        for (mod_path, items) in &mod_items {
            let mut scope = initial_module_scope(target, mod_path);
            converge_scope_items(
                target,
                mod_path,
                &items.iter().copied(),
                &snapshot,
                &mut scope,
            );
            if exports.get(mod_path) != Some(&scope) {
                exports.insert(mod_path.clone(), scope);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    exports
}

/// Whether `pat` names a `tir::TypeKind` variant (including through a local `TypeKind` alias),
/// ignoring `ast::TypeKind`.
fn pat_mentions_type_kind(pat: &syn::Pat, aliases: &[String]) -> bool {
    struct Finder<'a> {
        aliases: &'a [String],
        found: bool,
    }
    impl<'ast> Visit<'ast> for Finder<'_> {
        fn visit_path(&mut self, path: &'ast syn::Path) {
            if path.segments.len() >= 2
                && let Some(owner) = path.segments.iter().rev().nth(1)
            {
                let is_ast = path
                    .segments
                    .iter()
                    .rev()
                    .nth(2)
                    .is_some_and(|prev| prev.ident == "ast");
                let owner = &owner.ident;
                if !is_ast
                    && (owner == "TypeKind" || self.aliases.iter().any(|a| owner == a.as_str()))
                {
                    self.found = true;
                }
            }
            visit::visit_path(self, path);
        }
    }
    let mut finder = Finder {
        aliases,
        found: false,
    };
    finder.visit_pat(pat);
    finder.found
}

/// Whether `pat` is a catch-all wildcard (`_`, `other`, `..`, `(_, _)`, or an `|` holding one).
/// Guarded patterns (`syn::Pat::Guard`) are not wildcard arms and return `false`.
fn is_wildcard_pat(pat: &syn::Pat) -> bool {
    match pat {
        syn::Pat::Wild(_) | syn::Pat::Rest(_) => true,
        syn::Pat::Ident(ident) => match &ident.subpat {
            Some((_, sub)) => is_wildcard_pat(sub),
            None => ident
                .ident
                .to_string()
                .chars()
                .next()
                .is_some_and(|c| c.is_lowercase() || c == '_'),
        },
        syn::Pat::Tuple(tuple) => {
            !tuple.elems.is_empty() && tuple.elems.iter().all(is_wildcard_pat)
        }
        syn::Pat::Paren(paren) => is_wildcard_pat(&paren.pat),
        syn::Pat::Reference(reference) => is_wildcard_pat(&reference.pat),
        syn::Pat::Or(or) => or.cases.iter().any(is_wildcard_pat),
        _ => false,
    }
}

/// Collects local `TypeKind` aliases from a `use` tree and flags `TypeKind::*` or direct variant
/// imports, ignoring `ast::TypeKind`.
fn collect_type_kind_aliases(
    tree: &syn::UseTree,
    under_ast: bool,
    under_type_kind: bool,
    aliases: &mut Vec<String>,
    infer_aliases: &mut Vec<String>,
    saw_unqualified: &mut bool,
) {
    match tree {
        syn::UseTree::Path(path) => {
            if under_type_kind {
                *saw_unqualified = true;
                return;
            }
            let next_ast = path.ident == "ast";
            let next_tk = !under_ast && path.ident == "TypeKind";
            collect_type_kind_aliases(
                &path.tree,
                next_ast,
                next_tk,
                aliases,
                infer_aliases,
                saw_unqualified,
            );
        }
        syn::UseTree::Group(group) => {
            for item in &group.items {
                collect_type_kind_aliases(
                    item,
                    under_ast,
                    under_type_kind,
                    aliases,
                    infer_aliases,
                    saw_unqualified,
                );
            }
        }
        syn::UseTree::Rename(rename) => {
            if under_type_kind {
                if rename.ident == "self" {
                    aliases.push(rename.rename.to_string());
                } else {
                    if rename.ident == "Infer" {
                        infer_aliases.push(rename.rename.to_string());
                    }
                    *saw_unqualified = true;
                }
            } else if !under_ast && rename.ident == "TypeKind" {
                aliases.push(rename.rename.to_string());
            }
        }
        syn::UseTree::Name(name) => {
            if under_type_kind && name.ident != "self" {
                if name.ident == "Infer" {
                    infer_aliases.push("Infer".to_owned());
                }
                *saw_unqualified = true;
            }
        }
        syn::UseTree::Glob(_) => {
            if under_type_kind {
                infer_aliases.push("Infer".to_owned());
                *saw_unqualified = true;
            }
        }
    }
}

/// Pre-collects `use` and `type` aliases of `TypeKind` at scope entry before visiting items.
fn precollect_scope_aliases<'a>(
    items: impl Iterator<Item = &'a syn::Item> + Clone,
    aliases: &mut Vec<String>,
    mut infer_aliases: Option<&mut Vec<String>>,
    mut saw_unqualified: Option<&mut bool>,
) {
    let mut ignored_infer = Vec::new();
    let mut ignored_unqualified = false;
    for item in items.clone() {
        if let syn::Item::Use(item_use) = item {
            collect_type_kind_aliases(
                &item_use.tree,
                false,
                false,
                aliases,
                infer_aliases.as_deref_mut().unwrap_or(&mut ignored_infer),
                saw_unqualified
                    .as_deref_mut()
                    .unwrap_or(&mut ignored_unqualified),
            );
        }
    }
    for item in items {
        if let syn::Item::Type(item_type) = item
            && is_type_kind_type(&item_type.ty, aliases)
        {
            aliases.push(item_type.ident.to_string());
        }
    }
}

/// Whether `ty` names `tir::TypeKind` (or one of `aliases`), ignoring `ast::TypeKind`.
fn is_type_kind_type(ty: &syn::Type, aliases: &[String]) -> bool {
    let syn::Type::Path(path) = ty else {
        return false;
    };
    let Some(last) = path.path.segments.last() else {
        return false;
    };
    let is_ast = path
        .path
        .segments
        .iter()
        .rev()
        .nth(1)
        .is_some_and(|prev| prev.ident == "ast");
    !is_ast && (last.ident == "TypeKind" || aliases.iter().any(|a| last.ident == a.as_str()))
}

fn write_expr_name(buf: &mut String, expr: &syn::Expr) {
    match expr {
        syn::Expr::Lit(expr_lit) => match &expr_lit.lit {
            syn::Lit::Int(lit) => {
                buf.push_str(lit.base10_digits());
                buf.push_str(lit.suffix());
            }
            syn::Lit::Float(lit) => {
                buf.push_str(lit.base10_digits());
                buf.push_str(lit.suffix());
            }
            syn::Lit::Bool(lit) => buf.push_str(if lit.value { "true" } else { "false" }),
            syn::Lit::Char(lit) => {
                let _ = write!(buf, "{:?}", lit.value());
            }
            syn::Lit::Str(lit) => {
                let _ = write!(buf, "{:?}", lit.value());
            }
            _ => buf.push('_'),
        },
        syn::Expr::Path(expr_path) => write_path_name(buf, &expr_path.path),
        syn::Expr::Unary(unary) => {
            match unary.op {
                syn::UnOp::Neg(_) => buf.push('-'),
                syn::UnOp::Not(_) => buf.push('!'),
                _ => {
                    buf.push('_');
                    return;
                }
            }
            write_expr_name(buf, &unary.expr);
        }
        _ => buf.push('_'),
    }
}

fn write_bounds(
    buf: &mut String,
    bounds: &syn::punctuated::Punctuated<syn::TypeParamBound, syn::Token![+]>,
) {
    let mut wrote = false;
    for bound in bounds {
        if matches!(bound, syn::TypeParamBound::Lifetime(_)) {
            continue;
        }
        if wrote {
            buf.push_str(" + ");
        }
        wrote = true;
        match bound {
            syn::TypeParamBound::Trait(trait_bound) => write_path_name(buf, &trait_bound.path),
            _ => buf.push('_'),
        }
    }
    if !wrote {
        buf.push('_');
    }
}

fn write_generic_arg(buf: &mut String, arg: &syn::GenericArgument) {
    match arg {
        syn::GenericArgument::Lifetime(_) => {}
        syn::GenericArgument::Type(ty) => write_type_name(buf, ty),
        syn::GenericArgument::Const(expr) => write_expr_name(buf, expr),
        syn::GenericArgument::AssocType(assoc) => {
            let _ = write!(buf, "{}", assoc.ident);
            if let Some(generics) = &assoc.generics {
                write_angle_args(buf, generics);
            }
            buf.push_str(" = ");
            write_type_name(buf, &assoc.ty);
        }
        syn::GenericArgument::AssocConst(assoc) => {
            let _ = write!(buf, "{}", assoc.ident);
            if let Some(generics) = &assoc.generics {
                write_angle_args(buf, generics);
            }
            buf.push_str(" = ");
            write_expr_name(buf, &assoc.value);
        }
        syn::GenericArgument::Constraint(constraint) => {
            let _ = write!(buf, "{}", constraint.ident);
            if let Some(generics) = &constraint.generics {
                write_angle_args(buf, generics);
            }
            buf.push_str(": ");
            write_bounds(buf, &constraint.bounds);
        }
        _ => buf.push('?'),
    }
}

fn write_angle_args(buf: &mut String, args: &syn::AngleBracketedGenericArguments) {
    let mut non_lifetimes = args
        .args
        .iter()
        .filter(|arg| !matches!(arg, syn::GenericArgument::Lifetime(_)));
    let Some(first) = non_lifetimes.next() else {
        return;
    };
    buf.push('<');
    write_generic_arg(buf, first);
    for arg in non_lifetimes {
        buf.push_str(", ");
        write_generic_arg(buf, arg);
    }
    buf.push('>');
}

fn write_path_segment(buf: &mut String, segment: &syn::PathSegment) {
    let _ = write!(buf, "{}", segment.ident);
    match &segment.arguments {
        syn::PathArguments::None => {}
        syn::PathArguments::AngleBracketed(args) => write_angle_args(buf, args),
        syn::PathArguments::Parenthesized(args) => {
            buf.push('(');
            for (i, input) in args.inputs.iter().enumerate() {
                if i > 0 {
                    buf.push_str(", ");
                }
                write_type_name(buf, &input.ty);
            }
            buf.push(')');
            if let syn::ReturnType::Type(_, ret) = &args.output {
                buf.push_str(" -> ");
                write_type_name(buf, ret);
            }
        }
    }
}

fn write_path_name(buf: &mut String, path: &syn::Path) {
    if path.leading_colon.is_some() {
        buf.push_str("::");
    }
    for (i, segment) in path.segments.iter().enumerate() {
        if i > 0 {
            buf.push_str("::");
        }
        write_path_segment(buf, segment);
    }
}

fn write_qpath_name(buf: &mut String, qself: Option<&syn::QSelf>, path: &syn::Path) {
    let Some(qself) = qself else {
        write_path_name(buf, path);
        return;
    };
    buf.push('<');
    write_type_name(buf, &qself.ty);
    if qself.position > 0 {
        buf.push_str(" as ");
        for (i, segment) in path.segments.iter().take(qself.position).enumerate() {
            if i > 0 {
                buf.push_str("::");
            }
            write_path_segment(buf, segment);
        }
    }
    buf.push('>');
    for segment in path.segments.iter().skip(qself.position) {
        buf.push_str("::");
        write_path_segment(buf, segment);
    }
}

fn write_type_name(buf: &mut String, ty: &syn::Type) {
    match ty {
        syn::Type::Path(path) => write_qpath_name(buf, path.qself.as_ref(), &path.path),
        syn::Type::Reference(reference) => {
            buf.push('&');
            if reference.mutability.is_some() {
                buf.push_str("mut ");
            }
            write_type_name(buf, &reference.elem);
        }
        syn::Type::Ptr(ptr) => {
            match ptr.mutability {
                syn::PointerMutability::Const(_) => buf.push_str("*const "),
                syn::PointerMutability::Mut(_) => buf.push_str("*mut "),
            }
            write_type_name(buf, &ptr.elem);
        }
        syn::Type::Slice(slice) => {
            buf.push('[');
            write_type_name(buf, &slice.elem);
            buf.push(']');
        }
        syn::Type::Array(array) => {
            buf.push('[');
            write_type_name(buf, &array.elem);
            buf.push_str("; ");
            write_expr_name(buf, &array.len);
            buf.push(']');
        }
        syn::Type::Tuple(tuple) => {
            buf.push('(');
            for (i, elem) in tuple.elems.iter().enumerate() {
                if i > 0 {
                    buf.push_str(", ");
                }
                write_type_name(buf, elem);
            }
            if tuple.elems.len() == 1 {
                buf.push(',');
            }
            buf.push(')');
        }
        syn::Type::Paren(paren) => write_type_name(buf, &paren.elem),
        syn::Type::Group(group) => write_type_name(buf, &group.elem),
        syn::Type::Never(_) => buf.push('!'),
        syn::Type::FnPtr(fn_ptr) => {
            buf.push_str("fn(");
            for (i, input) in fn_ptr.inputs.iter().enumerate() {
                if i > 0 {
                    buf.push_str(", ");
                }
                write_type_name(buf, &input.ty);
            }
            if fn_ptr.variadic.is_some() {
                if !fn_ptr.inputs.is_empty() {
                    buf.push_str(", ");
                }
                buf.push_str("...");
            }
            buf.push(')');
            if let syn::ReturnType::Type(_, ret) = &fn_ptr.output {
                buf.push_str(" -> ");
                write_type_name(buf, ret);
            }
        }
        syn::Type::TraitObject(obj) => {
            buf.push_str("dyn ");
            write_bounds(buf, &obj.bounds);
        }
        syn::Type::ImplTrait(obj) => {
            buf.push_str("impl ");
            write_bounds(buf, &obj.bounds);
        }
        syn::Type::Macro(mac) => {
            write_path_name(buf, &mac.mac.path);
            buf.push('!');
        }
        _ => buf.push('_'),
    }
}

fn path_name(path: &syn::Path) -> String {
    let mut buf = String::new();
    write_path_name(&mut buf, path);
    buf
}

fn type_name(ty: &syn::Type) -> String {
    let mut buf = String::new();
    write_type_name(&mut buf, ty);
    buf
}

// `TypeKind` keeps `precollect_scope_aliases` to match `InferMatches` and scan `src/check/`
// and `src/codegen/`.
struct WildcardVisitor<'a> {
    target: WildcardTarget,
    aliases: Vec<String>,
    mod_exports: &'a ModExports,
    mod_path: Vec<String>,
    scope: ScopeBindings,
    saw_unqualified: bool,
    unresolved: Vec<String>,
    mod_stack: Vec<String>,
    impl_stack: Vec<String>,
    fn_stack: Vec<String>,
    counts: BTreeMap<String, usize>,
}

impl<'a> WildcardVisitor<'a> {
    fn new(target: WildcardTarget, mod_exports: &'a ModExports, mod_path: Vec<String>) -> Self {
        Self {
            target,
            aliases: Vec::new(),
            mod_exports,
            mod_path,
            scope: ScopeBindings::default(),
            saw_unqualified: false,
            unresolved: Vec::new(),
            mod_stack: Vec::new(),
            impl_stack: Vec::new(),
            fn_stack: Vec::new(),
            counts: BTreeMap::new(),
        }
    }

    fn scoped_prefix(&self) -> Option<String> {
        if let Some(parent) = self.fn_stack.last() {
            Some(parent.clone())
        } else if self.mod_stack.is_empty() {
            None
        } else {
            Some(self.mod_stack.join("::"))
        }
    }

    fn pat_mentions_target(&self, pat: &syn::Pat) -> bool {
        struct Finder<'a> {
            visitor: &'a WildcardVisitor<'a>,
            found: bool,
        }
        impl<'ast> Visit<'ast> for Finder<'_> {
            fn visit_path(&mut self, path: &'ast syn::Path) {
                if path.segments.len() >= 2 {
                    let segs: Vec<String> = path
                        .segments
                        .iter()
                        .take(path.segments.len() - 1)
                        .map(|seg| seg.ident.to_string())
                        .collect();
                    if resolve_type_enum_origin(
                        self.visitor.target,
                        &segs,
                        &self.visitor.mod_path,
                        &self.visitor.scope,
                        self.visitor.mod_exports,
                    ) == Some(EnumOrigin::Target)
                    {
                        self.found = true;
                    }
                }
                visit::visit_path(self, path);
            }
        }
        if self.target == WildcardTarget::TypeKind {
            return pat_mentions_type_kind(pat, &self.aliases);
        }
        let mut finder = Finder {
            visitor: self,
            found: false,
        };
        finder.visit_pat(pat);
        finder.found
    }

    fn enter_module_scope<'i>(&mut self, items: impl Iterator<Item = &'i syn::Item> + Clone) {
        self.scope = if let Some(exports) = self.mod_exports.get(&self.mod_path) {
            exports.clone()
        } else {
            let mut scope = initial_module_scope(self.target, &self.mod_path);
            converge_scope_items(
                self.target,
                &self.mod_path,
                &items,
                self.mod_exports,
                &mut scope,
            );
            scope
        };
        apply_scope_items(
            self.target,
            &self.mod_path,
            items,
            self.mod_exports,
            &self.scope,
            &mut ScopeBindings::default(),
            Some(&mut self.saw_unqualified),
            Some(&mut self.unresolved),
        );
    }

    fn enter_block_scope(&mut self, block: &syn::Block) {
        let items: Vec<&syn::Item> = block
            .stmts
            .iter()
            .filter_map(|stmt| match stmt {
                syn::Stmt::Item(item) if !item_attrs(item).is_some_and(is_test) => Some(item),
                _ => None,
            })
            .collect();
        if items.is_empty() {
            return;
        }
        converge_scope_items(
            self.target,
            &self.mod_path,
            &items.iter().copied(),
            self.mod_exports,
            &mut self.scope,
        );
        apply_scope_items(
            self.target,
            &self.mod_path,
            items.into_iter(),
            self.mod_exports,
            &self.scope,
            &mut ScopeBindings::default(),
            Some(&mut self.saw_unqualified),
            Some(&mut self.unresolved),
        );
    }
}

impl<'ast> Visit<'ast> for WildcardVisitor<'_> {
    fn visit_file(&mut self, file: &'ast syn::File) {
        let saved_aliases = self.aliases.len();
        let saved_scope = self.scope.clone();
        let items = file
            .items
            .iter()
            .filter(|item| !item_attrs(item).is_some_and(is_test));
        if self.target == WildcardTarget::TypeKind {
            precollect_scope_aliases(
                items,
                &mut self.aliases,
                None,
                Some(&mut self.saw_unqualified),
            );
        } else {
            self.enter_module_scope(items);
        }
        visit::visit_file(self, file);
        self.aliases.truncate(saved_aliases);
        self.scope = saved_scope;
    }

    fn visit_item(&mut self, item: &'ast syn::Item) {
        if !item_attrs(item).is_some_and(is_test) {
            visit::visit_item(self, item);
        }
    }

    fn visit_impl_item(&mut self, item: &'ast syn::ImplItem) {
        if !impl_item_attrs(item).is_some_and(is_test) {
            visit::visit_impl_item(self, item);
        }
    }

    fn visit_trait_item(&mut self, item: &'ast syn::TraitItem) {
        if !trait_item_attrs(item).is_some_and(is_test) {
            visit::visit_trait_item(self, item);
        }
    }

    fn visit_stmt(&mut self, stmt: &'ast syn::Stmt) {
        if !stmt_attrs(stmt).is_some_and(is_test) {
            visit::visit_stmt(self, stmt);
        }
    }

    fn visit_expr(&mut self, expr: &'ast syn::Expr) {
        if !expr_attrs(expr).is_some_and(is_test) {
            visit::visit_expr(self, expr);
        }
    }

    fn visit_arm(&mut self, arm: &'ast syn::Arm) {
        if !is_test(&arm.attrs) {
            visit::visit_arm(self, arm);
        }
    }

    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        let saved_aliases = self.aliases.len();
        let saved_scope = self.scope.clone();
        let name = item.ident.to_string();
        self.mod_stack.push(name.clone());
        self.mod_path.push(name);
        if let Some((_, items)) = &item.content {
            let non_test = items
                .iter()
                .filter(|item| !item_attrs(item).is_some_and(is_test));
            if self.target == WildcardTarget::TypeKind {
                precollect_scope_aliases(
                    non_test,
                    &mut self.aliases,
                    None,
                    Some(&mut self.saw_unqualified),
                );
            } else {
                self.enter_module_scope(non_test);
            }
        }
        visit::visit_item_mod(self, item);
        self.mod_path.pop();
        self.mod_stack.pop();
        self.aliases.truncate(saved_aliases);
        self.scope = saved_scope;
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        let saved_aliases = self.aliases.len();
        let saved_scope = self.scope.clone();
        let name = item.sig.ident.to_string();
        let key = match self.scoped_prefix() {
            Some(prefix) => format!("{prefix}::{name}"),
            None => name,
        };
        self.fn_stack.push(key);
        visit::visit_item_fn(self, item);
        self.fn_stack.pop();
        self.aliases.truncate(saved_aliases);
        self.scope = saved_scope;
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        let saved_aliases = self.aliases.len();
        let saved_scope = self.scope.clone();
        if self.target != WildcardTarget::TypeKind {
            let self_origin = if resolve_syn_type_origin(
                self.target,
                &item.self_ty,
                &self.mod_path,
                &self.scope,
                self.mod_exports,
            ) == Some(EnumOrigin::Target)
            {
                EnumOrigin::Target
            } else {
                EnumOrigin::Other
            };
            self.scope.enums.insert("Self".to_owned(), self_origin);
        }
        let self_name = type_name(&item.self_ty);
        let owner = match &item.trait_ {
            Some((trait_path, _)) => format!("<{self_name} as {}>", path_name(trait_path)),
            None => self_name,
        };
        let key = match self.scoped_prefix() {
            Some(prefix) => format!("{prefix}::{owner}"),
            None => owner,
        };
        self.impl_stack.push(key);
        visit::visit_item_impl(self, item);
        self.impl_stack.pop();
        self.aliases.truncate(saved_aliases);
        self.scope = saved_scope;
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        let saved_aliases = self.aliases.len();
        let saved_scope = self.scope.clone();
        let owner = self
            .impl_stack
            .last()
            .expect("an impl method should sit inside an impl");
        self.fn_stack.push(format!("{owner}::{}", item.sig.ident));
        visit::visit_impl_item_fn(self, item);
        self.fn_stack.pop();
        self.aliases.truncate(saved_aliases);
        self.scope = saved_scope;
    }

    fn visit_item_trait(&mut self, item: &'ast syn::ItemTrait) {
        let saved_aliases = self.aliases.len();
        let saved_scope = self.scope.clone();
        if self.target != WildcardTarget::TypeKind {
            self.scope
                .enums
                .insert("Self".to_owned(), EnumOrigin::Other);
        }
        let name = item.ident.to_string();
        let key = match self.scoped_prefix() {
            Some(prefix) => format!("{prefix}::{name}"),
            None => name,
        };
        self.impl_stack.push(key);
        visit::visit_item_trait(self, item);
        self.impl_stack.pop();
        self.aliases.truncate(saved_aliases);
        self.scope = saved_scope;
    }

    fn visit_trait_item_fn(&mut self, item: &'ast syn::TraitItemFn) {
        let saved_aliases = self.aliases.len();
        let saved_scope = self.scope.clone();
        let owner = self
            .impl_stack
            .last()
            .expect("a trait method should sit inside a trait");
        self.fn_stack.push(format!("{owner}::{}", item.sig.ident));
        visit::visit_trait_item_fn(self, item);
        self.fn_stack.pop();
        self.aliases.truncate(saved_aliases);
        self.scope = saved_scope;
    }

    fn visit_block(&mut self, block: &'ast syn::Block) {
        let saved_aliases = self.aliases.len();
        let saved_scope = self.scope.clone();
        if self.target == WildcardTarget::TypeKind {
            precollect_scope_aliases(
                block.stmts.iter().filter_map(|stmt| match stmt {
                    syn::Stmt::Item(item) if !item_attrs(item).is_some_and(is_test) => Some(item),
                    _ => None,
                }),
                &mut self.aliases,
                None,
                Some(&mut self.saw_unqualified),
            );
        } else {
            self.enter_block_scope(block);
        }
        visit::visit_block(self, block);
        self.aliases.truncate(saved_aliases);
        self.scope = saved_scope;
    }

    fn visit_item_use(&mut self, _: &'ast syn::ItemUse) {}

    fn visit_expr_match(&mut self, expr: &'ast syn::ExprMatch) {
        let matches_target = expr
            .arms
            .iter()
            .any(|arm| !is_test(&arm.attrs) && self.pat_mentions_target(&arm.pat));
        if matches_target {
            let n = expr
                .arms
                .iter()
                .filter(|arm| !is_test(&arm.attrs) && is_wildcard_pat(&arm.pat))
                .count();
            if n > 0 {
                let fn_key = self
                    .fn_stack
                    .last()
                    .cloned()
                    .unwrap_or_else(|| "<top-level>".to_owned());
                *self.counts.entry(fn_key).or_insert(0) += n;
            }
        }
        visit::visit_expr_match(self, expr);
    }
}

struct WildcardReport {
    counts: BTreeMap<(String, String), usize>,
    globs: Vec<String>,
    unresolved: Vec<(String, String)>,
}

fn collect_wildcards(target: WildcardTarget, files: &[(&str, &syn::File)]) -> WildcardReport {
    let mod_exports = if target == WildcardTarget::TypeKind {
        ModExports::new()
    } else {
        build_mod_exports(target, files)
    };
    let mut counts = BTreeMap::new();
    let mut globs = Vec::new();
    let mut unresolved = Vec::new();
    for &(file, parsed) in files {
        let mut visitor = WildcardVisitor::new(target, &mod_exports, file_module_path(file));
        visitor.visit_file(parsed);
        if visitor.saw_unqualified {
            globs.push(file.to_owned());
        }
        for path in visitor.unresolved {
            unresolved.push((file.to_owned(), path));
        }
        for (fn_key, count) in visitor.counts {
            counts.insert((file.to_owned(), fn_key), count);
        }
    }
    WildcardReport {
        counts,
        globs,
        unresolved,
    }
}

fn check_wildcards(
    target: WildcardTarget,
    report: &WildcardReport,
    allowed: &[(&str, &str, usize)],
) -> Vec<String> {
    let mut wrong = Vec::new();
    let label = target.qualified_name();
    let short = target.enum_name();
    for (file, path) in &report.unresolved {
        wrong.push(format!(
            "`{file}` has an unresolved `{short}` import (`{path}`): import it from `tir` or \
             `ast`"
        ));
    }
    for file in &report.globs {
        if target == WildcardTarget::TypeKind {
            wrong.push(format!(
                "`{file}` imports `TypeKind::*`: import `TypeKind` instead so wildcard matches \
                 stay checked"
            ));
        } else {
            wrong.push(format!(
                "`{file}` imports `{label}::*` or a variant directly: import `{short}` instead \
                 so wildcard matches stay checked"
            ));
        }
    }
    let found_view: BTreeMap<(&str, &str), usize> = report
        .counts
        .iter()
        .map(|((file, fn_key), &count)| ((file.as_str(), fn_key.as_str()), count))
        .collect();
    let mut keys: Vec<(&str, &str)> = found_view.keys().copied().collect();
    keys.extend(allowed.iter().map(|&(file, fn_key, _)| (file, fn_key)));
    keys.sort_unstable();
    keys.dedup();
    for (file, fn_key) in keys {
        let limit = allowed
            .iter()
            .find_map(|&(f, k, n)| (f == file && k == fn_key).then_some(n))
            .unwrap_or(0);
        let now = found_view.get(&(file, fn_key)).copied().unwrap_or(0);
        if now > limit {
            if target == WildcardTarget::TypeKind {
                let hint = if file.starts_with("check/") {
                    "list each `TypeKind` variant explicitly or use `check::infer::nominal`"
                } else {
                    "list each `TypeKind` variant explicitly"
                };
                wrong.push(format!(
                    "`{file}` (`{fn_key}`) has {now} wildcard `TypeKind` match arm(s), the row \
                     says {limit}: {hint} (CODING_STANDARDS.md)"
                ));
            } else {
                wrong.push(format!(
                    "`{file}` (`{fn_key}`) has {now} wildcard `{label}` match arm(s), the row \
                     says {limit}: list each `{short}` variant explicitly (CODING_STANDARDS.md)"
                ));
            }
        } else if now == 0 {
            wrong.push(format!(
                "`{file}` (`{fn_key}`) has no wildcard `{label}` match arm: remove its row"
            ));
        } else if now < limit {
            wrong.push(format!(
                "`{file}` (`{fn_key}`) has {now} wildcard `{label}` match arm(s), the row says \
                 {limit}: lower the row"
            ));
        }
    }
    wrong
}

/// Counts catch-all wildcard arms in `match` expressions over `TypeKind` per function in `file`,
/// and reports whether `file` imports `TypeKind` variants directly or via a glob.
fn count_type_kind_wildcards(file: &syn::File) -> (BTreeMap<String, usize>, bool) {
    let empty = ModExports::new();
    let mut visitor = WildcardVisitor::new(WildcardTarget::TypeKind, &empty, Vec::new());
    visitor.visit_file(file);
    (visitor.counts, visitor.saw_unqualified)
}

fn collect_type_kind_wildcards(
    files: &[(&str, &syn::File)],
) -> (BTreeMap<(String, String), usize>, Vec<String>) {
    let report = collect_wildcards(WildcardTarget::TypeKind, files);
    (report.counts, report.globs)
}

/// Wildcard arm counts in `match` expressions over `TypeKind` for each non-test function in
/// `src/check/` and `src/codegen/`, keyed by `(file, fn)`.
fn type_kind_wildcards() -> (BTreeMap<(String, String), usize>, Vec<String>) {
    let report = ir_wildcards(WildcardTarget::TypeKind);
    (report.counts, report.globs)
}

fn check_type_kind_wildcards(
    found: &BTreeMap<(String, String), usize>,
    globs: &[String],
    allowed: &[(&str, &str, usize)],
) -> Vec<String> {
    let report = WildcardReport {
        counts: found.clone(),
        globs: globs.to_vec(),
        unresolved: Vec::new(),
    };
    check_wildcards(WildcardTarget::TypeKind, &report, allowed)
}

fn ir_wildcards(target: WildcardTarget) -> WildcardReport {
    let root = sisuc_src();
    let seeds = match target {
        WildcardTarget::TypeKind => vec![root.join("check/mod.rs"), root.join("codegen/mod.rs")],
        WildcardTarget::TirExprKind => vec![lib(), root.join("main.rs")],
        WildcardTarget::MirProjection | WildcardTarget::MirTerminator => {
            vec![root.join("mir/mod.rs"), root.join("codegen/mod.rs")]
        }
    };
    let parsed = non_test_files(&root, &seeds);
    let inputs: Vec<(&str, &syn::File)> = parsed
        .iter()
        .map(|(file, ast)| (file.as_str(), ast))
        .collect();
    collect_wildcards(target, &inputs)
}

const ALLOWED_TYPE_KIND_WILDCARDS: &[(&str, &str, usize)] = &[
    ("check/alias.rs", "Checker::alias_path", 1),
    ("check/alias.rs", "Checker::make_check_with", 1),
    ("check/alias.rs", "ty_args", 1),
    ("check/any.rs", "Checker::any_misfit", 2),
    ("check/any.rs", "Checker::conversion_at", 1),
    ("check/any.rs", "Checker::converts_to_any", 1),
    ("check/any.rs", "Checker::make_any", 1),
    ("check/any.rs", "any_target", 1),
    ("check/any.rs", "mentions_self", 1),
    ("check/array.rs", "Checker::element", 1),
    ("check/array.rs", "expected_element", 1),
    ("check/array.rs", "optional_element", 1),
    ("check/assoc.rs", "Checker::closure_entries", 1),
    ("check/assoc.rs", "Checker::closure_len", 1),
    ("check/assoc.rs", "Checker::interfaces_for", 1),
    ("check/assoc.rs", "Checker::is_unknown", 1),
    ("check/assoc.rs", "Checker::member_type", 1),
    ("check/call.rs", "Checker::built_in_arity", 1),
    ("check/call.rs", "Checker::call_through", 1),
    ("check/call.rs", "Checker::idiom_of", 1),
    ("check/call.rs", "Checker::refuse_builtin", 1),
    ("check/call.rs", "Checker::reject_array_lacking", 1),
    ("check/call.rs", "Checker::unknown_call", 1),
    ("check/cycle.rs", "Checker::dbg_show", 1),
    ("check/cycle.rs", "Checker::growth", 1),
    ("check/cycle.rs", "Checker::shown_params_with", 1),
    ("check/cycle.rs", "Graph::args", 1),
    ("check/cycle.rs", "Graph::made", 1),
    ("check/cycle.rs", "Graph::types", 1),
    ("check/cycle.rs", "depths_and_assoc", 1),
    ("check/cycle.rs", "inline_of", 1),
    ("check/cycle.rs", "named", 1),
    ("check/enums.rs", "Buildable::node_of", 1),
    ("check/enums.rs", "Buildable::verdict", 1),
    ("check/enums.rs", "Checker::holds_of", 1),
    ("check/enums.rs", "Checker::holds_table", 1),
    ("check/enums.rs", "inline_enums::collect", 1),
    ("check/enums.rs", "names_itself::find", 1),
    ("check/exhaust.rs", "column", 1),
    ("check/expectation.rs", "Expectation::payload", 1),
    ("check/expr.rs", "open_any", 1),
    ("check/expr.rs", "takes_unit", 1),
    ("check/extend.rs", "Checker::extend_target", 1),
    ("check/extend.rs", "Checker::owner_args", 1),
    ("check/extend.rs", "holder_of", 1),
    ("check/extend.rs", "method_holder", 1),
    ("check/generic.rs", "Bindings::resolve_kind", 1),
    ("check/generic.rs", "Bindings::unknown_in", 1),
    ("check/generic.rs", "Checker::blamed_part", 2),
    ("check/generic.rs", "Checker::generic_method", 2),
    ("check/generic.rs", "Checker::infer_call", 3),
    ("check/generic.rs", "Checker::lone_mismatch", 1),
    ("check/generic.rs", "Checker::meet_parts", 1),
    ("check/generic.rs", "Checker::method_args", 1),
    ("check/generic.rs", "Checker::path_method", 1),
    ("check/generic.rs", "Checker::required_join", 1),
    ("check/generic.rs", "Makes::of", 1),
    ("check/generic.rs", "fill_holes", 1),
    ("check/generic.rs", "inferred_origin", 1),
    ("check/generic.rs", "mark_by_assoc", 1),
    ("check/generic.rs", "names_marked_in", 1),
    ("check/generic.rs", "names_outside_in", 1),
    ("check/generic.rs", "params_named::walk", 1),
    ("check/generic.rs", "walk_parts", 1),
    ("check/infer/inspect.rs", "Table::find_mismatch_var_in", 3),
    ("check/infer/inspect.rs", "Table::find_occurs_var_in", 3),
    ("check/infer/inspect.rs", "Table::peel_array_raw", 1),
    ("check/infer/inspect.rs", "Table::peel_enum_raw", 1),
    ("check/infer/inspect.rs", "Table::peel_optional_raw", 1),
    ("check/infer/shape.rs", "can_fill_clash", 2),
    ("check/infer/unify.rs", "Table::conflict_pair", 1),
    ("check/infer/unify.rs", "Table::unify_work_item", 1),
    ("check/interface.rs", "Checker::add_bound_with", 1),
    ("check/interface.rs", "Checker::bound", 1),
    ("check/interface.rs", "Checker::conforms", 1),
    ("check/interface.rs", "Checker::leaf", 1),
    ("check/interface.rs", "nesting", 1),
    ("check/join.rs", "Checker::conflict", 1),
    ("check/join.rs", "Checker::drop_opened", 1),
    ("check/join.rs", "Checker::enter", 3),
    ("check/join.rs", "fill_in", 1),
    ("check/join.rs", "part_in", 1),
    ("check/join/join_report.rs", "Checker::open_name", 1),
    ("check/member.rs", "Checker::field_is_array", 1),
    ("check/member.rs", "Checker::find_field", 1),
    ("check/member.rs", "Checker::missing_method", 1),
    ("check/mod.rs", "Checker::owner_bounds", 1),
    ("check/mod.rs", "as_optional", 1),
    ("check/mod.rs", "payload", 1),
    ("check/optional.rs", "Checker::some_of", 1),
    ("check/optional.rs", "some_shape", 1),
    ("check/pattern.rs", "Checker::name_pattern", 1),
    ("check/pattern.rs", "Checker::variant_pattern", 1),
    ("check/pattern.rs", "literal_fits", 1),
    ("check/pattern.rs", "variant_inside", 1),
    ("check/place.rs", "Checker::chain_mut_self_call", 1),
    ("check/place.rs", "Checker::place", 1),
    ("check/place.rs", "Checker::receiver_writes", 1),
    ("check/place.rs", "Checker::struct_place", 1),
    ("check/place.rs", "Checker::struct_walk", 1),
    ("check/range.rs", "Checker::cannot_slice", 1),
    ("check/range.rs", "Checker::range_write", 1),
    ("check/string.rs", "Checker::precision_help", 1),
    ("check/unused_names.rs", "Checker::record_shown_any", 1),
    ("check/unused_names.rs", "Checker::shown_types", 1),
    ("codegen/any.rs", "Codegen::to_any", 1),
    ("codegen/deep.rs", "Codegen::counts", 1),
    ("codegen/deep.rs", "Codegen::drop_weight", 1),
    ("codegen/deep.rs", "Codegen::part_frames", 1),
    ("codegen/deep.rs", "Codegen::recursing", 1),
    ("codegen/enums.rs", "Codegen::store_boxed", 1),
    ("codegen/enums.rs", "nested", 1),
    ("codegen/layout.rs", "Codegen::find_niche", 1),
    ("codegen/rc.rs", "Codegen::count_counted", 1),
    ("codegen/rc.rs", "Codegen::equal", 1),
    ("codegen/rc.rs", "Codegen::reflexive", 1),
    ("codegen/rc.rs", "array_layers", 1),
    ("codegen/rc.rs", "counted_core", 1),
    ("codegen/rc.rs", "reaching_unreflexive", 1),
    ("codegen/show.rs", "Codegen::define_show", 2),
    ("codegen/show.rs", "Codegen::interpolate_compound", 1),
    ("codegen/show.rs", "Codegen::show_value", 1),
    ("codegen/string.rs", "Codegen::interpolate", 2),
];

/// GIVEN the count of catch-all wildcard arms in `match` expressions over `TypeKind` in each
/// non-test function of `src/check/` and `src/codegen/`
/// WHEN the functions are counted again
/// THEN no file imports `TypeKind::*`, no function exceeds its row, and lower counts update it
#[test]
fn type_kind_wildcards_should_not_grow() {
    let (found, globs) = type_kind_wildcards();
    let wrong = check_type_kind_wildcards(&found, &globs, ALLOWED_TYPE_KIND_WILDCARDS);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

const ALLOWED_TIR_EXPR_KIND_WILDCARDS: &[(&str, &str, usize)] = &[
    ("check/branch.rs", "Checker::join_blocks", 1),
    ("check/constant.rs", "evaluate", 1),
    ("check/cycle.rs", "Checker::instantiation_graph", 1),
    ("check/cycle.rs", "Checker::operator_edges", 1),
    ("check/expr.rs", "Checker::expr_kind", 1),
    ("check/expr.rs", "Checker::no_value_cause", 1),
    ("check/expr.rs", "callee", 1),
    ("check/expr.rs", "without_value", 1),
    ("check/join.rs", "Checker::open_target_at", 1),
    ("check/join.rs", "Checker::wraps_text", 1),
    ("check/join.rs", "Leaf::of", 1),
    ("check/join.rs", "given", 1),
    ("check/join.rs", "nested_leaves", 1),
    ("check/join/join_report.rs", "Checker::unit_cause", 1),
    ("check/mut_args.rs", "Checker::hide", 1),
    ("check/mut_args.rs", "Checker::index_step", 1),
    ("check/number.rs", "Checker::nan_comparison", 1),
    ("check/operator.rs", "Checker::integers", 1),
    ("check/place.rs", "Checker::read_pushed", 1),
    ("check/place.rs", "Checker::write", 1),
    ("check/place.rs", "is_path", 1),
    ("check/place.rs", "same_index", 1),
    ("check/place.rs", "same_place", 1),
    ("check/place.rs", "spilled_index", 1),
    ("check/place.rs", "try_unread", 1),
    ("check/stmt.rs", "Checker::collect", 1),
    ("check/stmt.rs", "Checker::read_locals", 1),
    ("mir/lower.rs", "Lowering::path", 1),
    ("mir/lower/pattern.rs", "Lowering::borrowed_place", 1),
    ("mono.rs", "Mono::expr_kind", 1),
    ("mono.rs", "assert_concrete", 1),
];

const ALLOWED_MIR_PROJECTION_WILDCARDS: &[(&str, &str, usize)] = &[
    ("mir/certify.rs", "overlaps", 1),
    ("mir/certify.rs", "same_projections", 1),
    ("mir/mod.rs", "Projection::projected", 1),
];

const ALLOWED_MIR_TERMINATOR_WILDCARDS: &[(&str, &str, usize)] = &[
    ("codegen/mod.rs", "empty_goto_ends", 1),
    ("codegen/mod.rs", "tail_return", 1),
];

/// GIVEN the count of catch-all wildcard arms in `match` expressions over `tir::ExprKind` in
/// each non-test function of `src/`
/// WHEN the functions are counted again
/// THEN no file has unresolved or unqualified `ExprKind` imports, and every function matches its
/// row
#[test]
fn tir_expr_kind_wildcards_should_not_grow() {
    let report = ir_wildcards(WildcardTarget::TirExprKind);
    let wrong = check_wildcards(
        WildcardTarget::TirExprKind,
        &report,
        ALLOWED_TIR_EXPR_KIND_WILDCARDS,
    );
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// GIVEN the count of catch-all wildcard arms in `match` expressions over `mir::Projection` in
/// each non-test function of `src/mir/` and `src/codegen/`
/// WHEN the functions are counted again
/// THEN no file has unqualified `Projection` imports, and every function matches its row
#[test]
fn mir_projection_wildcards_should_not_grow() {
    let report = ir_wildcards(WildcardTarget::MirProjection);
    let wrong = check_wildcards(
        WildcardTarget::MirProjection,
        &report,
        ALLOWED_MIR_PROJECTION_WILDCARDS,
    );
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// GIVEN the count of catch-all wildcard arms in `match` expressions over `mir::Terminator` in
/// each non-test function of `src/mir/` and `src/codegen/`
/// WHEN the functions are counted again
/// THEN no file has unqualified `Terminator` imports, and every function matches its row
#[test]
fn mir_terminator_wildcards_should_not_grow() {
    let report = ir_wildcards(WildcardTarget::MirTerminator);
    let wrong = check_wildcards(
        WildcardTarget::MirTerminator,
        &report,
        ALLOWED_MIR_TERMINATOR_WILDCARDS,
    );
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// GIVEN synthetic probes for `tir::ExprKind`, `mir::Projection`, and `mir::Terminator`
/// WHEN wildcards grow, shrink, or disappear, or when files use glob or variant imports
/// THEN the ratchet rejects every mismatch and every unqualified import
#[test]
fn ir_wildcard_ratchets_should_reject_growth_shrink_and_unqualified_imports() {
    let cases = [
        (
            WildcardTarget::TirExprKind,
            "tir/probe.rs",
            "fn shrunk(e: tir::ExprKind) -> bool { match e { tir::ExprKind::Int(_) => true, _ => false } }
             fn grown(e: tir::ExprKind) -> bool { match e { tir::ExprKind::Int(_) => true, _ => false } }",
            "use crate::tir::ExprKind::*;
             fn f(e: ExprKind) -> bool { match e { Int(_) => true, _ => false } }",
            "use crate::tir::ExprKind::{Int};
             fn f(e: ExprKind) -> bool { match e { Int(_) => true, _ => false } }",
        ),
        (
            WildcardTarget::MirProjection,
            "mir/probe.rs",
            "fn shrunk(p: mir::Projection) -> bool { match p { mir::Projection::Field { .. } => true, _ => false } }
             fn grown(p: mir::Projection) -> bool { match p { mir::Projection::Field { .. } => true, _ => false } }",
            "use crate::mir::Projection::*;
             fn f(p: Projection) -> bool { match p { Field { .. } => true, _ => false } }",
            "use crate::mir::Projection::{Field};
             fn f(p: Projection) -> bool { match p { Field { .. } => true, _ => false } }",
        ),
        (
            WildcardTarget::MirTerminator,
            "codegen/probe.rs",
            "fn shrunk(t: mir::Terminator) -> bool { match t { mir::Terminator::Goto(_) => true, _ => false } }
             fn grown(t: mir::Terminator) -> bool { match t { mir::Terminator::Goto(_) => true, _ => false } }",
            "use crate::mir::Terminator::*;
             fn f(t: Terminator) -> bool { match t { Goto(_) => true, _ => false } }",
            "use crate::mir::Terminator::{Goto};
             fn f(t: Terminator) -> bool { match t { Goto(_) => true, _ => false } }",
        ),
    ];
    for (target, file, match_src, glob_src, variant_src) in cases {
        let parsed = syn::parse_file(match_src).expect("the IR match probe should parse");
        let report = collect_wildcards(target, &[(file, &parsed)]);
        assert!(
            report.globs.is_empty() && report.unresolved.is_empty(),
            "match probe should have no import error for {}",
            target.qualified_name()
        );
        let allowed = [(file, "shrunk", 2), (file, "gone", 1)];
        let errors = check_wildcards(target, &report, &allowed);
        for (fn_name, needle) in [
            ("shrunk", "lower the row"),
            ("gone", "remove its row"),
            ("grown", "wildcard"),
        ] {
            assert!(
                errors
                    .iter()
                    .any(|e| e.contains(fn_name) && e.contains(needle)),
                "missing `{needle}` for `{fn_name}` in {}: {errors:?}",
                target.qualified_name()
            );
        }

        for (kind, bad_src) in [("glob", glob_src), ("variant", variant_src)] {
            let bad = syn::parse_file(bad_src).expect("the import probe should parse");
            let bad_report = collect_wildcards(target, &[(file, &bad)]);
            assert_eq!(
                bad_report.globs,
                vec![file.to_owned()],
                "{kind} import should be rejected for {}",
                target.qualified_name()
            );
            let bad_errors = check_wildcards(target, &bad_report, &[]);
            assert!(
                bad_errors
                    .iter()
                    .any(|e| e.contains("imports") && e.contains(file)),
                "{kind} import should fail check_wildcards for {}: {bad_errors:?}",
                target.qualified_name()
            );
        }
    }
}

const EXPR_KIND_SHADOWING_PROBE: &str = "
    use crate::tir::ExprKind;
    fn both_arms(a: ast::ExprKind, b: ExprKind) -> bool {
        let _ = match a { ast::ExprKind::Name(_) => true, _ => false };
        match b { ExprKind::Int(_) => true, _ => false }
    }
    fn shadow_tir_with_ast(a: ast::ExprKind, b: ExprKind) -> bool {
        use crate::tir::ExprKind as K;
        let outer_before = match b { K::Int(_) => true, _ => false };
        let inner = {
            use crate::ast::ExprKind as K;
            match a { K::Name(_) => true, _ => false }
        };
        let outer_after = match b { K::Int(_) => true, _ => false };
        outer_before && inner && outer_after
    }
    fn shadow_ast_with_tir(a: ast::ExprKind, b: ExprKind) -> bool {
        use crate::ast::ExprKind as K;
        let outer_before = match a { K::Name(_) => true, _ => false };
        let inner = {
            use crate::tir::ExprKind as K;
            match b { K::Int(_) => true, _ => false }
        };
        let outer_after = match a { K::Name(_) => true, _ => false };
        outer_before && inner && outer_after
    }
    mod child {
        use super::ExprKind;
        fn in_child(b: ExprKind) -> bool {
            match b { ExprKind::Int(_) => true, _ => false }
        }
    }
    mod forward_use {
        use t::ExprKind;
        use crate::tir as t;
        fn in_forward_use(b: ExprKind) -> bool {
            match b { ExprKind::Int(_) => true, _ => false }
        }
    }
    mod forward_type {
        use crate::tir::ExprKind;
        type A = B;
        type B = ExprKind;
        fn in_forward_type(b: A) -> bool {
            match b { A::Int(_) => true, _ => false }
        }
    }
    mod glob_tir {
        use crate::tir::*;
        fn in_glob_tir(b: ExprKind) -> bool {
            match b { ExprKind::Int(_) => true, _ => false }
        }
    }
    mod glob_super {
        use super::*;
        fn in_glob_super(b: ExprKind) -> bool {
            match b { ExprKind::Int(_) => true, _ => false }
        }
    }
    mod super_alias {
        use super::ExprKind as K;
        fn in_super_alias(b: K) -> bool {
            match b { K::Int(_) => true, _ => false }
        }
    }
    mod explicit_tir_before_glob_ast {
        use crate::tir::ExprKind;
        use crate::ast::*;
        fn keeps_tir(b: ExprKind) -> bool {
            match b { ExprKind::Int(_) => true, _ => false }
        }
    }
    mod explicit_ast_before_glob_super {
        use crate::ast::ExprKind;
        use super::*;
        fn keeps_ast(a: ExprKind) -> bool {
            match a { ExprKind::Name(_) => true, _ => false }
        }
    }
    mod variant_ast_before_glob_super {
        use ExprKind::Name;
        use crate::ast::ExprKind;
        use super::*;
        fn ignores_ast(a: ExprKind) -> bool {
            match a { ExprKind::Name(_) => true, _ => false }
        }
    }
    mod glob_shadow_parent {
        use crate::ast as t;
        type B = crate::ast::ExprKind;
        mod forward_use_over_glob {
            use t::ExprKind;
            use crate::tir as t;
            use super::*;
            fn in_forward_use(b: ExprKind) -> bool {
                match b { ExprKind::Int(_) => true, _ => false }
            }
        }
        mod forward_type_over_glob {
            type A = B;
            type B = crate::tir::ExprKind;
            use super::*;
            fn in_forward_type(b: A) -> bool {
                match b { A::Int(_) => true, _ => false }
            }
        }
    }
";

const EXPR_KIND_TIR_PROBE: &str = "
    impl ExprKind {
        fn is_zero(&self) -> bool {
            match self { Self::Int(0) => true, _ => false }
        }
    }
    fn shadowed_in_tir(a: ast::ExprKind, b: ExprKind) -> bool {
        {
            use crate::ast::ExprKind;
            let _ = match a { ExprKind::Name(_) => true, _ => false };
        }
        match b { ExprKind::Int(_) => true, _ => false }
    }
";

const EXPR_KIND_FILE_CHILD: &str = "
    use super::ExprKind;
    fn in_file_child(b: ExprKind) -> bool {
        match b { ExprKind::Int(_) => true, _ => false }
    }
";

/// GIVEN probes mixing `ast::ExprKind` and `tir::ExprKind`, forward items, globs, and aliases
/// WHEN the `tir::ExprKind` wildcard visitor checks each probe
/// THEN it counts only `tir::ExprKind` wildcards and flags unresolved and aliased-glob imports
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "probe checks shadowing, glob, and alias import cases together"
)]
fn tir_expr_kind_wildcards_should_ignore_ast_expr_kind_and_respect_shadowing() {
    let probe =
        syn::parse_file(EXPR_KIND_SHADOWING_PROBE).expect("the shadowing probe should parse");
    let tir_probe = syn::parse_file(EXPR_KIND_TIR_PROBE).expect("the tir probe should parse");
    let file_child =
        syn::parse_file(EXPR_KIND_FILE_CHILD).expect("the child file probe should parse");
    let report = collect_wildcards(
        WildcardTarget::TirExprKind,
        &[
            ("check/parent.rs", &probe),
            ("check/parent/leaf.rs", &file_child),
            ("tir.rs", &tir_probe),
        ],
    );
    assert!(
        report.globs.is_empty() && report.unresolved.is_empty(),
        "valid shadowing probe should have no import error: globs={:?}, unresolved={:?}",
        report.globs,
        report.unresolved
    );
    let want: BTreeMap<(String, String), usize> = [
        (("check/parent.rs", "both_arms"), 1),
        (("check/parent.rs", "child::in_child"), 1),
        (
            ("check/parent.rs", "explicit_tir_before_glob_ast::keeps_tir"),
            1,
        ),
        (("check/parent.rs", "forward_type::in_forward_type"), 1),
        (("check/parent.rs", "forward_use::in_forward_use"), 1),
        (
            (
                "check/parent.rs",
                "glob_shadow_parent::forward_type_over_glob::in_forward_type",
            ),
            1,
        ),
        (
            (
                "check/parent.rs",
                "glob_shadow_parent::forward_use_over_glob::in_forward_use",
            ),
            1,
        ),
        (("check/parent.rs", "glob_super::in_glob_super"), 1),
        (("check/parent.rs", "glob_tir::in_glob_tir"), 1),
        (("check/parent.rs", "shadow_ast_with_tir"), 1),
        (("check/parent.rs", "shadow_tir_with_ast"), 2),
        (("check/parent.rs", "super_alias::in_super_alias"), 1),
        (("check/parent/leaf.rs", "in_file_child"), 1),
        (("tir.rs", "ExprKind::is_zero"), 1),
        (("tir.rs", "shadowed_in_tir"), 1),
    ]
    .into_iter()
    .map(|((f, k), v)| ((f.to_owned(), k.to_owned()), v))
    .collect();
    assert_eq!(
        report.counts, want,
        "only tir::ExprKind wildcards should count across shadowing and super:: imports"
    );

    let unresolved_src = "use crate::missing::ExprKind;\n\
                          fn f(e: ExprKind) -> bool { match e { ExprKind::Int(_) => true, _ => false } }";
    let unresolved = syn::parse_file(unresolved_src).expect("the unresolved probe should parse");
    let bad_report = collect_wildcards(
        WildcardTarget::TirExprKind,
        &[("check/bad.rs", &unresolved)],
    );
    let bad_errors = check_wildcards(WildcardTarget::TirExprKind, &bad_report, &[]);
    assert!(
        bad_errors.iter().any(|e| e.contains("unresolved")),
        "unresolved ExprKind import should fail: {bad_errors:?}"
    );

    for (kind, bad_src) in [
        (
            "alias glob",
            "use crate::tir::ExprKind as K; use K::*;
             fn f(e: K) -> bool { match e { Int(_) => true, _ => false } }",
        ),
        (
            "alias variant",
            "use crate::tir::ExprKind as K; use K::Int;
             fn f(e: K) -> bool { match e { Int(_) => true, _ => false } }",
        ),
        (
            "variant before explicit and glob",
            "use ExprKind::Int; use crate::tir::ExprKind; use crate::ast::*;
             fn f(e: ExprKind) -> bool { match e { Int(_) => true, _ => false } }",
        ),
    ] {
        let parsed = syn::parse_file(bad_src).expect("the alias import probe should parse");
        let alias_report = collect_wildcards(
            WildcardTarget::TirExprKind,
            &[("check/alias_bad.rs", &parsed)],
        );
        assert_eq!(
            alias_report.globs,
            vec!["check/alias_bad.rs".to_owned()],
            "{kind} import should set globs"
        );
        let alias_errors = check_wildcards(WildcardTarget::TirExprKind, &alias_report, &[]);
        assert!(
            alias_errors
                .iter()
                .any(|e| e.contains("imports") && e.contains("check/alias_bad.rs")),
            "{kind} import should fail check_wildcards: {alias_errors:?}"
        );
    }
}

const INFER_EDGE_PROBES: &[(&str, &str, usize)] = &[
    (
        "cfg(test) local statement",
        "fn f() { #[cfg(test)] let _ = TypeKind::Infer(InferId(0)); }",
        0,
    ),
    (
        "cfg(test) impl method",
        "impl X { #[cfg(test)] fn f(t: Type) -> bool { matches!(t.kind(), TypeKind::Infer(_)) } }",
        0,
    ),
    (
        "guarded write_back unreachable arm",
        r#"fn f(t: Type, ok: bool) -> bool {
            match t.kind() {
                TypeKind::Infer(_) if ok => {
                    unreachable!("the checker's write_back should leave no inference variable")
                }
                _ => false,
            }
        }"#,
        1,
    ),
    (
        "bare write_back unreachable arm",
        r#"fn f(t: Type) -> bool {
            match t.kind() {
                TypeKind::Infer(_) => unreachable!("the checker's write_back should leave no inference variable"),
                _ => false,
            }
        }"#,
        0,
    ),
    (
        "semicolon block write_back unreachable arm",
        r#"fn f(t: Type) -> bool {
            match t.kind() {
                TypeKind::Infer(_) => {
                    unreachable!("the checker's write_back should leave no inference variable");
                }
                _ => false,
            }
        }"#,
        0,
    ),
    (
        "TypeKind glob import",
        "fn f(k: TypeKind) -> bool { use crate::types::TypeKind::*; matches!(k, Infer(_)) }",
        1,
    ),
    (
        "TypeKind glob import ignores ast::TypeKind::Infer",
        "fn f(k: ast::TypeKind) -> bool { use crate::types::TypeKind::*; matches!(k, ast::TypeKind::Infer(_)) }",
        0,
    ),
    (
        "renamed Infer variant import",
        "fn f(k: TypeKind) -> bool { use crate::tir::TypeKind::Infer as I; matches!(k, I(_)) }",
        1,
    ),
    (
        "type alias to TypeKind",
        "fn f(k: TypeKind) -> bool { type AliasKind = TypeKind; matches!(k, AliasKind::Infer(_)) }",
        1,
    ),
    (
        "guarded matches! macro",
        "fn f(k: TypeKind, ok: bool) -> bool { matches!(k, TypeKind::Infer(_) if ok) }",
        1,
    ),
    (
        "vec! macro with TypeKind::Infer",
        "fn f(id: InferId) -> Vec<TypeKind> { vec![TypeKind::Infer(id); 2] }",
        1,
    ),
    (
        "block scope restores aliases",
        "fn a(k: TypeKind) -> bool { use crate::tir::TypeKind::Infer as I; type AK = TypeKind; matches!(k, I(_)) && matches!(k, AK::Infer(_)) }
         fn b(k: Other) -> bool { matches!(k, I(_)) || matches!(k, AK::Infer(_)) }",
        2,
    ),
    (
        "module scope restores aliases",
        "mod inner { use crate::tir::TypeKind::Infer as I; type AK = TypeKind; fn a(k: TypeKind) -> bool { matches!(k, I(_)) && matches!(k, AK::Infer(_)) } }
         fn outside(k: Other) -> bool { matches!(k, I(_)) || matches!(k, AK::Infer(_)) }",
        2,
    ),
    (
        "cfg(test) match arm",
        "fn f(k: TypeKind) -> bool { match k { #[cfg(test)] TypeKind::Infer(_) => true, _ => false } }",
        0,
    ),
    (
        "cfg(test) return matches!",
        "fn f(k: TypeKind) -> bool { #[cfg(test)] return matches!(k, TypeKind::Infer(_)); false }",
        0,
    ),
    (
        "alias use after function",
        "fn f(k: TypeKind) -> bool { matches!(k, TK::Infer(_)) } use crate::tir::TypeKind as TK;",
        1,
    ),
];

/// GIVEN synthetic Rust code with `TypeKind::Infer` in comments, strings, tests, and real code
/// WHEN the infer guard counts `TypeKind::Infer` uses in the syntax tree
/// THEN it ignores comments, strings, `write_back` unreachable arms, and tests while counting
/// real AST uses
#[test]
fn infer_match_guard_should_ignore_comments_and_count_ast_matches() {
    const PROBE: &str = r#"
        // TypeKind::Infer(_) in a line comment should not count.
        /// TypeKind::Infer(_) in a doc comment should not count.
        const LABEL: &str = "types::TypeKind::Infer";
        fn in_match(t: Type) -> bool {
            match t.kind() {
                TypeKind::Infer(_) => true,
                _ => false,
            }
        }
        fn in_matches_macro(t: Type) -> bool {
            matches!(t.kind(), TypeKind::Optional(_) | TypeKind::Infer(_))
        }
        fn in_nested_macro(t: Type) {
            assert!(matches!(t.kind(), TypeKind::Infer(_)));
        }
        fn in_if_let(t: Type) -> bool {
            if let TypeKind::Infer(_) = t.kind() { true } else { false }
        }
        fn in_expr() -> TypeKind {
            TypeKind::Infer(InferId(0))
        }
        fn in_alias(t: Type) -> bool {
            use crate::tir::TypeKind as TK;
            matches!(t.kind(), TK::Infer(_))
        }
        fn write_back_unreachable(t: Type) -> bool {
            match t.kind() {
                TypeKind::Infer(_) => {
                    unreachable!("the checker's write_back should leave no inference variable")
                }
                _ => false,
            }
        }
        fn ast_kind(t: ast::Type) -> bool {
            matches!(t.kind, ast::TypeKind::Infer(_))
        }
        #[cfg(test)]
        mod tests {
            fn ignored(t: Type) -> bool {
                matches!(t.kind(), TypeKind::Infer(_))
            }
        }
    "#;
    let probe = syn::parse_file(PROBE).expect("the infer probe should parse");
    assert_eq!(
        count_infer_matches(&probe),
        6,
        "only real AST TypeKind::Infer uses outside comments, strings, unreachable, ast, and tests should count"
    );

    let mut found = BTreeMap::new();
    found.insert("check/example.rs".to_owned(), 2);
    let errors = check_infer_matches(&found, &[("check/example.rs", 1)]);
    assert_eq!(errors.len(), 1, "expected one ratchet failure");
    assert!(
        errors[0].contains("check::infer::nominal"),
        "failure message should mention check::infer::nominal: {}",
        errors[0]
    );

    for &(label, src, want) in INFER_EDGE_PROBES {
        let parsed = syn::parse_file(src).unwrap_or_else(|e| panic!("{label} should parse: {e}"));
        assert_eq!(count_infer_matches(&parsed), want, "{label}");
    }
}

/// GIVEN synthetic `match` expressions over `TypeKind` and other enums
const WILDCARD_COUNT_PROBE: &str = "\
    fn wild(t: Type) -> bool { match t.kind() { TypeKind::Array(_) => true, _ => false } }
    fn pair_wild(a: Type, b: Type) -> bool {
        match (a.kind(), b.kind()) {
            (TypeKind::Array(_), TypeKind::Array(_)) => true,
            (TypeKind::Optional(_), _) => true,
            (TypeKind::Infer(_), _) => true,
            (_, TypeKind::Enum(..)) => true,
            (Helper::Release, _) => true,
            (_, _) => false,
        }
    }
    fn rest_wild(a: Type, b: Type) -> bool {
        match (a.kind(), b.kind()) {
            (TypeKind::I64, TypeKind::I64) => true,
            (..) => false,
        }
    }
    fn binding_wild(t: Type) -> bool {
        match t.kind() { TypeKind::I64 => true, other => false }
    }
    fn guarded(t: Type, ok: bool) -> bool {
        match t.kind() { TypeKind::I64 => true, _ if ok => true, TypeKind::Bool => false }
    }
    fn aliased_use(t: Type) -> bool {
        use crate::tir::TypeKind as TK;
        match t.kind() { TK::I64 => true, _ => false }
    }
    fn aliased_group(t: Type) -> bool {
        use crate::tir::TypeKind::{self as GK};
        match t.kind() { GK::I64 => true, _ => false }
    }
    fn aliased_type(t: Type) -> bool {
        type AliasKind = TypeKind;
        match t.kind() { AliasKind::I64 => true, _ => false }
    }
    fn aliased_use_after(t: Type) -> bool {
        match t.kind() { LaterTK::I64 => true, _ => false }
    }
    use crate::tir::TypeKind as LaterTK;
    fn cfg_test_arm(t: Type) -> bool {
        match t.kind() {
            TypeKind::I64 => true,
            #[cfg(test)]
            _ => false,
        }
    }
    fn cfg_test_return(t: Type) -> bool {
        #[cfg(test)]
        return match t.kind() { TypeKind::I64 => true, _ => false };
        false
    }
    fn ast_kind(t: ast::Type) -> bool {
        match t.kind { ast::TypeKind::Name(_) => true, _ => false }
    }
    fn other_enum(x: Option<i64>) -> bool { match x { Some(_) => true, _ => false } }
    impl Checker {
        #[cfg(test)]
        fn test_method(t: Type) -> bool { match t.kind() { TypeKind::I64 => true, _ => false } }
    }
    #[cfg(test)]
    impl Checker {
        fn in_test_impl(t: Type) -> bool { match t.kind() { TypeKind::I64 => true, _ => false } }
    }
    #[cfg(test)]
    mod tests {
        fn ignored(t: Type) -> bool { match t.kind() { TypeKind::I64 => true, _ => false } }
    }";

/// GIVEN synthetic `match` expressions over `TypeKind` and other enums
/// WHEN the wildcard guard counts catch-all arms
/// THEN it counts `_`, `(..)`, `(_, _)`, bindings, and `TypeKind` aliases per function. It
/// rejects direct `TypeKind` variant or glob imports, and ignores guards, one-sided pairs,
/// `ast::TypeKind`, other enums, and tests.
#[test]
fn type_kind_wildcard_guard_should_count_only_catch_all_arms() {
    let probe = syn::parse_file(WILDCARD_COUNT_PROBE).expect("the wildcard probe should parse");
    let want: BTreeMap<String, usize> = [
        ("aliased_group", 1),
        ("aliased_type", 1),
        ("aliased_use", 1),
        ("aliased_use_after", 1),
        ("binding_wild", 1),
        ("pair_wild", 1),
        ("rest_wild", 1),
        ("wild", 1),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect();
    assert_eq!(
        count_type_kind_wildcards(&probe),
        (want, false),
        "only wild, pair_wild, rest_wild, binding_wild, and the alias forms should count"
    );

    for (label, src) in [
        (
            "bare glob",
            "use crate::tir::TypeKind::*;
             fn f(t: Type) -> bool { match t.kind() { I64 => true, _ => false } }",
        ),
        (
            "grouped glob",
            "use crate::tir::TypeKind::{*};
             fn f(t: Type) -> bool { match t.kind() { I64 => true, _ => false } }",
        ),
        (
            "direct variant import",
            "use crate::tir::TypeKind::{I64};
             fn f(t: Type) -> bool { match t.kind() { I64 => true, _ => false } }",
        ),
    ] {
        let parsed = syn::parse_file(src).expect("the import probe should parse");
        assert_eq!(
            count_type_kind_wildcards(&parsed),
            (BTreeMap::new(), true),
            "{label} should be flagged"
        );
    }
}

/// GIVEN files, impls, generic specializations, trait impls, and non-path self types
/// WHEN wildcards move across functions, generic impls, and files
/// THEN the ratchet keys each site and flags every removed or added wildcard
#[test]
fn type_kind_wildcard_guard_should_key_by_file_and_function() {
    const PROBE_A: &str = "\
        fn alpha(t: Type) -> bool { match t.kind() { TypeKind::I64 => true, TypeKind::Bool => false } }
        fn beta(t: Type) -> bool { match t.kind() { TypeKind::I64 => true, _ => false } }
        fn shared(t: Type) -> bool { match t.kind() { TypeKind::I64 => true, TypeKind::Bool => false } }
        impl First {
            fn check(t: Type) -> bool { match t.kind() { TypeKind::I64 => true, _ => false } }
        }
        impl Second {
            fn check(t: Type) -> bool { match t.kind() { TypeKind::I64 => true, _ => false } }
        }
        impl Trait for First {
            fn check(t: Type) -> bool { match t.kind() { TypeKind::I64 => true, _ => false } }
        }
        impl Wrap<u8> {
            fn check(t: Type) -> bool { match t.kind() { TypeKind::I64 => true, TypeKind::Bool => false } }
        }
        impl Wrap<bool> {
            fn check(t: Type) -> bool { match t.kind() { TypeKind::I64 => true, _ => false } }
        }
        impl Trait<u8> for Wrap<u8> {
            fn check(t: Type) -> bool { match t.kind() { TypeKind::I64 => true, _ => false } }
        }
        impl Trait<bool> for Wrap<u8> {
            fn check(t: Type) -> bool { match t.kind() { TypeKind::I64 => true, _ => false } }
        }
        impl [u8] {
            fn check(t: Type) -> bool { match t.kind() { TypeKind::I64 => true, _ => false } }
        }
        impl &str {
            fn check(t: Type) -> bool { match t.kind() { TypeKind::I64 => true, _ => false } }
        }
        trait Helper {
            fn help(t: Type) -> bool { match t.kind() { TypeKind::I64 => true, _ => false } }
        }
        mod inner {
            fn helper(t: Type) -> bool { match t.kind() { TypeKind::I64 => true, _ => false } }
        }
    ";
    const PROBE_B: &str = "\
        fn shared(t: Type) -> bool { match t.kind() { TypeKind::I64 => true, _ => false } }
    ";
    let probe_a = syn::parse_file(PROBE_A).expect("probe A should parse");
    let probe_b = syn::parse_file(PROBE_B).expect("probe B should parse");
    let (found, globs) =
        collect_type_kind_wildcards(&[("check/a.rs", &probe_a), ("check/b.rs", &probe_b)]);
    assert!(globs.is_empty(), "probes should not trigger glob check");
    let allowed = [
        ("check/a.rs", "&str::check", 1),
        ("check/a.rs", "<First as Trait>::check", 1),
        ("check/a.rs", "<Wrap<u8> as Trait<bool>>::check", 1),
        ("check/a.rs", "<Wrap<u8> as Trait<u8>>::check", 1),
        ("check/a.rs", "First::check", 1),
        ("check/a.rs", "Helper::help", 1),
        ("check/a.rs", "Second::check", 1),
        ("check/a.rs", "Wrap<u8>::check", 1),
        ("check/a.rs", "[u8]::check", 1),
        ("check/a.rs", "alpha", 1),
        ("check/a.rs", "inner::helper", 1),
        ("check/a.rs", "shared", 1),
    ];
    let errors = check_type_kind_wildcards(&found, &globs, &allowed);
    let expected = [
        ("`check/a.rs` (`Wrap<u8>::check`)", "remove its row"),
        (
            "`check/a.rs` (`Wrap<bool>::check`)",
            "check::infer::nominal",
        ),
        ("`check/a.rs` (`alpha`)", "remove its row"),
        ("`check/a.rs` (`beta`)", "check::infer::nominal"),
        ("`check/a.rs` (`shared`)", "remove its row"),
        ("`check/b.rs` (`shared`)", "check::infer::nominal"),
    ];
    assert_eq!(
        errors.len(),
        expected.len(),
        "unexpected errors: {errors:?}"
    );
    for (site, needle) in expected {
        assert!(
            errors
                .iter()
                .any(|e| e.contains(site) && e.contains(needle)),
            "missing expected error for {site} ({needle}): {errors:?}"
        );
    }

    let mut codegen_found = BTreeMap::new();
    codegen_found.insert(("codegen/a.rs".to_owned(), "f".to_owned()), 1);
    let codegen_errors = check_type_kind_wildcards(&codegen_found, &[], &[]);
    assert_eq!(codegen_errors.len(), 1, "expected one codegen error");
    assert!(
        codegen_errors[0].contains("list each `TypeKind` variant explicitly")
            && !codegen_errors[0].contains("check::infer::nominal"),
        "unexpected codegen hint: {}",
        codegen_errors[0]
    );
}

/// GIVEN temporary source trees rooted at `lib.rs` with inline modules and at `main.rs`
/// WHEN `non_test_files` discovers non-test modules from each root
/// THEN it finds `outer/inner.rs` and `helper.rs` and skips `#[cfg(test)]` modules
#[test]
fn non_test_files_should_walk_inline_modules_and_main_root() {
    struct TempDir(PathBuf);
    impl Drop for TempDir {
        fn drop(&mut self) {
            drop(fs::remove_dir_all(&self.0));
        }
    }

    let root = std::env::temp_dir().join(format!("sisuc_arch_mods_{}", std::process::id()));
    drop(fs::remove_dir_all(&root));
    let lib_src = root.join("lib_crate/src");
    let main_src = root.join("bin_crate/src");
    fs::create_dir_all(lib_src.join("outer")).expect("lib_crate/src/outer should be created");
    fs::create_dir_all(&main_src).expect("bin_crate/src should be created");
    let _guard = TempDir(root);

    fs::write(
        lib_src.join("lib.rs"),
        "mod outer { mod inner; #[cfg(test)] mod t; }\n#[cfg(test)] mod tests;\n",
    )
    .expect("lib.rs should be written");
    fs::write(lib_src.join("outer/inner.rs"), "pub fn ok() {}\n")
        .expect("outer/inner.rs should be written");
    fs::write(lib_src.join("outer/t.rs"), "pub fn skip() {}\n")
        .expect("outer/t.rs should be written");
    fs::write(lib_src.join("tests.rs"), "pub fn skip() {}\n").expect("tests.rs should be written");

    let mut lib_found: Vec<String> = non_test_files(&lib_src, &[lib_src.join("lib.rs")])
        .into_iter()
        .map(|(path, _)| path)
        .collect();
    lib_found.sort();
    assert_eq!(lib_found, ["lib.rs", "outer/inner.rs"]);

    fs::write(main_src.join("main.rs"), "mod helper;\n").expect("main.rs should be written");
    fs::write(main_src.join("helper.rs"), "pub fn help() {}\n")
        .expect("helper.rs should be written");

    let mut main_found: Vec<String> = non_test_files(&main_src, &[main_src.join("main.rs")])
        .into_iter()
        .map(|(path, _)| path)
        .collect();
    main_found.sort();
    assert_eq!(main_found, ["helper.rs", "main.rs"]);
}

/// GIVEN a temporary crate where `a.rs` declares an out-of-line `mod leaf;` inside an inline
/// `mod inner { ... }` and a `#[cfg(test)] mod test_only;` sibling
/// WHEN `uses_from` walks its non-test modules
/// THEN it resolves `a/inner/leaf.rs`, records the cross-module use, and skips `test_only`
#[test]
fn uses_should_resolve_out_of_line_modules_inside_inline_modules() {
    struct TempDir(PathBuf);
    impl Drop for TempDir {
        fn drop(&mut self) {
            drop(fs::remove_dir_all(&self.0));
        }
    }

    let root = std::env::temp_dir().join(format!("sisuc_arch_uses_{}", std::process::id()));
    drop(fs::remove_dir_all(&root));
    let src = root.join("src");
    fs::create_dir_all(src.join("a/inner")).expect("src/a/inner should be created");
    let _guard = TempDir(root);

    fs::write(src.join("lib.rs"), "mod a;\nmod b;\nmod c;\nmod d;\n")
        .expect("lib.rs should be written");
    fs::write(
        src.join("a.rs"),
        "mod inner { mod leaf; #[cfg(test)] mod test_only; }\n",
    )
    .expect("a.rs should be written");
    let leaf = src.join("a/inner/leaf.rs");
    fs::write(&leaf, "use crate::b::X;\nuse super::super::super::c::Y;\n")
        .expect("leaf.rs should be written");
    fs::write(src.join("a/inner/test_only.rs"), "use crate::d::Z;\n")
        .expect("test_only.rs should be written");
    fs::write(src.join("b.rs"), "pub struct X;\n").expect("b.rs should be written");
    fs::write(src.join("c.rs"), "pub struct Y;\n").expect("c.rs should be written");
    fs::write(src.join("d.rs"), "pub struct Z;\n").expect("d.rs should be written");

    let top = vec![
        "a".to_owned(),
        "b".to_owned(),
        "c".to_owned(),
        "d".to_owned(),
    ];
    let edges = uses_from(src.join("lib.rs"), &top);
    assert_eq!(edges.get(&("a".to_owned(), "b".to_owned())), Some(&leaf));
    assert_eq!(edges.get(&("a".to_owned(), "c".to_owned())), Some(&leaf));
    assert_eq!(edges.len(), 2, "unexpected edges: {edges:?}");
}

const COVERAGE_WALKERS: &[&str] = &["walk_stmt", "walk_place", "walk_expr"];

fn is_tir_walker_pattern(path: &syn::Path) -> bool {
    let mut iter = path.segments.iter();
    if iter.next().is_some_and(|seg| seg.ident == "tir") {
        return true;
    }
    path.segments.iter().any(|seg| {
        matches!(
            seg.ident.to_string().as_str(),
            "Stmt" | "Place" | "ExprKind"
        )
    })
}

fn path_text(path: &syn::Path) -> String {
    path.segments
        .iter()
        .map(|seg| seg.ident.to_string())
        .collect::<Vec<_>>()
        .join("::")
}

struct RestPatternGuard {
    walker: String,
    violations: Vec<String>,
}

impl<'ast> Visit<'ast> for RestPatternGuard {
    fn visit_pat_struct(&mut self, pat: &'ast syn::PatStruct) {
        if pat.rest.is_some() && is_tir_walker_pattern(&pat.path) {
            self.violations.push(format!(
                "`{}` uses `..` in `{}`",
                self.walker,
                path_text(&pat.path)
            ));
        }
        visit::visit_pat_struct(self, pat);
    }

    fn visit_pat_tuple_struct(&mut self, pat: &'ast syn::PatTupleStruct) {
        if pat.elems.iter().any(|p| matches!(p, syn::Pat::Rest(_)))
            && is_tir_walker_pattern(&pat.path)
        {
            self.violations.push(format!(
                "`{}` uses `..` in `{}`",
                self.walker,
                path_text(&pat.path)
            ));
        }
        visit::visit_pat_tuple_struct(self, pat);
    }
}

/// Reports every `..` rest pattern over `tir::` struct or variant patterns in the coverage
/// walkers, and asserts that all three walker functions exist.
fn coverage_walker_rest_patterns(file: &syn::File) -> Vec<String> {
    let mut found = BTreeSet::new();
    let mut violations = Vec::new();
    for item in &file.items {
        let syn::Item::Fn(func) = item else {
            continue;
        };
        let name = func.sig.ident.to_string();
        if !COVERAGE_WALKERS.contains(&name.as_str()) {
            continue;
        }
        found.insert(name.clone());
        let mut visitor = RestPatternGuard {
            walker: name,
            violations: Vec::new(),
        };
        visitor.visit_block(&func.block);
        violations.extend(visitor.violations);
    }
    for &expected in COVERAGE_WALKERS {
        assert!(
            found.contains(expected),
            "coverage.rs should define `{expected}`"
        );
    }
    violations
}

/// GIVEN `crates/sisuc/src/coverage.rs` parsed with `syn`
/// WHEN `walk_stmt`, `walk_place`, and `walk_expr` are checked for `..` rest patterns
/// THEN all three walkers exist and destructure every `tir::` field explicitly
#[test]
fn coverage_walkers_should_not_use_rest_patterns() {
    let file = source(&sisuc_src().join("coverage.rs"));
    let violations = coverage_walker_rest_patterns(&file);
    assert!(
        violations.is_empty(),
        "list every field explicitly with `field: _` in coverage.rs walkers:\n{}",
        violations.join("\n")
    );
}

struct RawFindGuard<'a> {
    file: &'a str,
    violations: Vec<String>,
}

impl<'ast> Visit<'ast> for RawFindGuard<'_> {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        if !item_attrs(item).is_some_and(is_test) {
            visit::visit_item(self, item);
        }
    }

    fn visit_impl_item(&mut self, item: &'ast syn::ImplItem) {
        if !impl_item_attrs(item).is_some_and(is_test) {
            visit::visit_impl_item(self, item);
        }
    }

    fn visit_trait_item(&mut self, item: &'ast syn::TraitItem) {
        if !trait_item_attrs(item).is_some_and(is_test) {
            visit::visit_trait_item(self, item);
        }
    }

    fn visit_stmt(&mut self, stmt: &'ast syn::Stmt) {
        if !stmt_attrs(stmt).is_some_and(is_test) {
            visit::visit_stmt(self, stmt);
        }
    }

    fn visit_expr(&mut self, expr: &'ast syn::Expr) {
        if !expr_attrs(expr).is_some_and(is_test) {
            visit::visit_expr(self, expr);
        }
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        if call.method == "find"
            && call.args.len() == 1
            && let Some(syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(text),
                ..
            })) = call.args.first()
        {
            let value = text.value();
            if value == "?." || value == "//" {
                let advice = if value == "?." {
                    "Source::token_in_gap"
                } else {
                    "Source.comments"
                };
                self.violations.push(format!(
                    "`{}` calls `.find(\"{value}\")`; use `{advice}` instead",
                    self.file
                ));
            }
        }
        visit::visit_expr_method_call(self, call);
    }
}

/// Reports every non-test `.find("?.")` or `.find("//")` call in `file`.
fn raw_check_find_calls(file_name: &str, file: &syn::File) -> Vec<String> {
    let mut visitor = RawFindGuard {
        file: file_name,
        violations: Vec::new(),
    };
    visitor.visit_file(file);
    visitor.violations
}

/// GIVEN every non-test module under `crates/sisuc/src/check/`
/// WHEN each syntax tree is checked for `.find("?.")` and `.find("//")` calls
/// THEN none exist, so callers use `Source::token_in_gap` or `Source.comments`
#[test]
fn check_module_should_not_use_raw_find_for_optional_chain_or_comments() {
    let src = sisuc_src();
    let mut violations = Vec::new();
    for (file, parsed) in non_test_files(&src, &[src.join("check/mod.rs")]) {
        violations.extend(raw_check_find_calls(&file, &parsed));
    }
    assert!(
        violations.is_empty(),
        "use `Source::token_in_gap` or `Source.comments` instead of raw `find`:\n{}",
        violations.join("\n")
    );
}

/// GIVEN synthetic coverage walkers and `check/` snippets with violations and test code
/// WHEN `coverage_walker_rest_patterns` and `raw_check_find_calls` inspect them
/// THEN both helpers report every real violation and ignore clean and `#[cfg(test)]` code
#[test]
fn coverage_rest_pattern_and_check_raw_find_guards_should_reject_violations() {
    let dirty_walkers = syn::parse_file(
        "fn walk_stmt(s: tir::Stmt) { match s { tir::Stmt::Let { init, .. } => {} _ => {} } }
         fn walk_place(p: tir::Place) { match p { tir::Place::Local(_) => {} _ => {} } }
         fn walk_expr(e: tir::ExprKind) { match e { tir::ExprKind::MutCall { call, .. } => {} tir::ExprKind::Int(..) => {} _ => {} } }",
    )
    .expect("dirty walker snippet should parse");
    let walker_violations = coverage_walker_rest_patterns(&dirty_walkers);
    assert_eq!(
        walker_violations.len(),
        3,
        "unexpected walker violations: {walker_violations:?}"
    );
    assert!(
        walker_violations
            .iter()
            .any(|v| v.contains("walk_stmt") && v.contains("tir::Stmt::Let"))
    );
    assert!(
        walker_violations
            .iter()
            .any(|v| v.contains("walk_expr") && v.contains("tir::ExprKind::MutCall"))
    );
    assert!(
        walker_violations
            .iter()
            .any(|v| v.contains("walk_expr") && v.contains("tir::ExprKind::Int"))
    );

    let clean_walkers = syn::parse_file(
        "fn walk_stmt(s: tir::Stmt) { match s { tir::Stmt::Let { local: _, init } => {} _ => {} } }
         fn walk_place(p: tir::Place) { match p { tir::Place::Local(_) => {} _ => {} } }
         fn walk_expr(e: tir::ExprKind) { match e { tir::ExprKind::MutCall { call, back: _ } => {} _ => {} } }",
    )
    .expect("clean walker snippet should parse");
    assert_eq!(
        coverage_walker_rest_patterns(&clean_walkers),
        Vec::<String>::new()
    );

    let find_probe = syn::parse_file(
        "fn bad(src: &str) {
             let _ = src.find(\"?.\");
             let _ = src.find(\"//\");
         }
         #[cfg(test)]
         mod tests {
             fn ok(src: &str) {
                 let _ = src.find(\"?.\");
                 let _ = src.find(\"//\");
             }
         }",
    )
    .expect("raw find snippet should parse");
    let find_violations = raw_check_find_calls("check/probe.rs", &find_probe);
    assert_eq!(
        find_violations.len(),
        2,
        "unexpected raw find violations: {find_violations:?}"
    );
    assert!(
        find_violations
            .iter()
            .any(|v| v.contains("check/probe.rs") && v.contains(".find(\"?.\")"))
    );
    assert!(
        find_violations
            .iter()
            .any(|v| v.contains("check/probe.rs") && v.contains(".find(\"//\")"))
    );
}

#[derive(Default)]
struct GapFileSymbols {
    free_fns: BTreeSet<String>,
    inherent_methods: BTreeSet<(String, String)>,
    trait_methods: BTreeSet<(String, String, String)>,
    trait_impl_methods: BTreeSet<(String, String)>,
    trait_defaults: BTreeSet<(String, String)>,
    derived_traits: BTreeSet<(String, String)>,
}

struct GapIndex {
    types: BTreeSet<String>,
    traits: BTreeSet<String>,
    files: BTreeMap<String, GapFileSymbols>,
}

fn file_module_prefix(relative: &str) -> Vec<String> {
    let mut path = vec!["sisuc".to_owned()];
    if relative == "lib.rs" {
        return path;
    }
    let stem = relative
        .strip_suffix("/mod.rs")
        .or_else(|| relative.strip_suffix(".rs"))
        .unwrap_or(relative);
    path.extend(stem.split('/').map(str::to_owned));
    path
}

fn type_last_ident(ty: &syn::Type) -> Option<String> {
    match ty {
        syn::Type::Path(tp) => tp.path.segments.last().map(|s| s.ident.to_string()),
        syn::Type::Group(g) => type_last_ident(&g.elem),
        _ => None,
    }
}

fn collect_derive_idents(attrs: &[syn::Attribute], out: &mut Vec<String>) {
    for attr in attrs {
        if !attr.path().is_ident("derive") {
            continue;
        }
        drop(attr.parse_nested_meta(|meta| {
            if let Some(seg) = meta.path.segments.last() {
                out.push(seg.ident.to_string());
            }
            Ok(())
        }));
    }
}

fn collect_derives(
    attrs: &[syn::Attribute],
    type_ident: &str,
    out: &mut BTreeSet<(String, String)>,
) {
    let mut traits = Vec::new();
    collect_derive_idents(attrs, &mut traits);
    for trait_ident in traits {
        out.insert((type_ident.to_owned(), trait_ident));
    }
}

fn is_derived_method(trait_ident: &str, method: &str) -> bool {
    matches!(
        (trait_ident, method),
        ("Clone", "clone" | "clone_from")
            | ("Debug", "fmt")
            | ("PartialEq", "eq" | "ne")
            | ("Hash", "hash")
            | ("PartialOrd", "partial_cmp")
            | ("Ord", "cmp")
            | ("Default", "default")
    )
}

// shortcut: named functions nested inside closures need `{closure#N}` numbering matching rustc HIR;
// upgrade if a gap ever lands inside a closure body.
struct NestedFnCollector<'a, F> {
    prefix: &'a mut Vec<String>,
    record: &'a mut F,
}

impl<'ast, F: FnMut(String)> Visit<'ast> for NestedFnCollector<'_, F> {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        if item_attrs(item).is_some_and(is_test) {
            return;
        }
        if let syn::Item::Fn(func) = item {
            self.prefix.push(func.sig.ident.to_string());
            (self.record)(self.prefix.join("::"));
            self.visit_block(&func.block);
            self.prefix.pop();
        }
    }

    fn visit_stmt(&mut self, stmt: &'ast syn::Stmt) {
        if !stmt_attrs(stmt).is_some_and(is_test) {
            visit::visit_stmt(self, stmt);
        }
    }

    fn visit_expr(&mut self, expr: &'ast syn::Expr) {
        if !expr_attrs(expr).is_some_and(is_test) && !matches!(expr, syn::Expr::Closure(_)) {
            visit::visit_expr(self, expr);
        }
    }
}

fn collect_nested_fns(
    block: &syn::Block,
    prefix: &mut Vec<String>,
    mut record: impl FnMut(String),
) {
    let mut visitor = NestedFnCollector {
        prefix,
        record: &mut record,
    };
    visitor.visit_block(block);
}

fn skip_token(input: syn::parse::ParseStream<'_>) {
    drop(input.step(|c| c.token_tree().ok_or_else(|| c.error("expected token"))));
}

fn collect_macro_items(
    input: syn::parse::ParseStream<'_>,
    mod_path: &[String],
    types: &mut BTreeSet<String>,
    syms: &mut GapFileSymbols,
) -> syn::Result<()> {
    let mut pending_derives = Vec::new();
    while !input.is_empty() {
        if input.peek(syn::Token![#]) {
            if let Ok(attrs) = input.call(syn::Attribute::parse_outer) {
                collect_derive_idents(&attrs, &mut pending_derives);
            } else {
                skip_token(input);
            }
        } else if input.peek(syn::Token![struct])
            || input.peek(syn::Token![enum])
            || input.peek(syn::Token![union])
        {
            skip_token(input);
            if let Ok(ident) = input.parse::<syn::Ident>() {
                let name = ident.to_string();
                types.insert(format!("{}::{name}", mod_path.join("::")));
                for trait_ident in pending_derives.drain(..) {
                    syms.derived_traits.insert((name.clone(), trait_ident));
                }
            } else {
                pending_derives.clear();
            }
        } else if input.peek(syn::Token![impl]) {
            pending_derives.clear();
            skip_token(input);
            if let Ok(self_ident) = input.parse::<syn::Ident>()
                && input.peek(syn::token::Brace)
            {
                let content;
                syn::braced!(content in input);
                while !content.is_empty() {
                    if content.peek(syn::Token![fn]) {
                        skip_token(&content);
                        if let Ok(method) = content.parse::<syn::Ident>() {
                            syms.inherent_methods
                                .insert((self_ident.to_string(), method.to_string()));
                        }
                    } else {
                        skip_token(&content);
                    }
                }
            }
        } else if input.peek(syn::token::Brace) {
            pending_derives.clear();
            let content;
            syn::braced!(content in input);
            collect_macro_items(&content, mod_path, types, syms)?;
        } else {
            if input.peek(syn::Token![;]) {
                pending_derives.clear();
            }
            skip_token(input);
        }
    }
    Ok(())
}

fn collect_gap_impl(imp: &syn::ItemImpl, syms: &mut GapFileSymbols) {
    let self_ident = type_last_ident(&imp.self_ty);
    let trait_ident = imp
        .trait_
        .as_ref()
        .and_then(|(path, _)| path.segments.last().map(|s| s.ident.to_string()));
    for impl_item in &imp.items {
        if impl_item_attrs(impl_item).is_some_and(is_test) {
            continue;
        }
        let syn::ImplItem::Fn(func) = impl_item else {
            continue;
        };
        let method = func.sig.ident.to_string();
        let mut prefix = vec![method.clone()];
        if let Some(trait_name) = &trait_ident {
            syms.trait_impl_methods
                .insert((trait_name.clone(), method.clone()));
            if let Some(ident) = &self_ident {
                syms.trait_methods
                    .insert((ident.clone(), trait_name.clone(), method));
            }
            collect_nested_fns(&func.block, &mut prefix, |nested| {
                syms.trait_impl_methods
                    .insert((trait_name.clone(), nested.clone()));
                if let Some(ident) = &self_ident {
                    syms.trait_methods
                        .insert((ident.clone(), trait_name.clone(), nested));
                }
            });
        } else if let Some(ident) = &self_ident {
            syms.inherent_methods.insert((ident.clone(), method));
            collect_nested_fns(&func.block, &mut prefix, |nested| {
                syms.inherent_methods.insert((ident.clone(), nested));
            });
        }
    }
}

fn collect_gap_items(
    items: &[syn::Item],
    mod_path: &mut Vec<String>,
    types: &mut BTreeSet<String>,
    traits: &mut BTreeSet<String>,
    syms: &mut GapFileSymbols,
) {
    for item in items {
        if item_attrs(item).is_some_and(is_test) {
            continue;
        }
        match item {
            syn::Item::Mod(m) => {
                if let Some((_, inner)) = &m.content {
                    mod_path.push(m.ident.to_string());
                    collect_gap_items(inner, mod_path, types, traits, syms);
                    mod_path.pop();
                }
            }
            syn::Item::Fn(func) => {
                mod_path.push(func.sig.ident.to_string());
                syms.free_fns.insert(mod_path.join("::"));
                collect_nested_fns(&func.block, mod_path, |nested| {
                    syms.free_fns.insert(nested);
                });
                mod_path.pop();
            }
            syn::Item::Struct(s) => {
                let ident = s.ident.to_string();
                types.insert(format!("{}::{ident}", mod_path.join("::")));
                collect_derives(&s.attrs, &ident, &mut syms.derived_traits);
            }
            syn::Item::Enum(e) => {
                let ident = e.ident.to_string();
                types.insert(format!("{}::{ident}", mod_path.join("::")));
                collect_derives(&e.attrs, &ident, &mut syms.derived_traits);
            }
            syn::Item::Union(u) => {
                let ident = u.ident.to_string();
                types.insert(format!("{}::{ident}", mod_path.join("::")));
                collect_derives(&u.attrs, &ident, &mut syms.derived_traits);
            }
            syn::Item::Trait(tr) => {
                let trait_name = tr.ident.to_string();
                traits.insert(format!("{}::{trait_name}", mod_path.join("::")));
                for trait_item in &tr.items {
                    if trait_item_attrs(trait_item).is_some_and(is_test) {
                        continue;
                    }
                    if let syn::TraitItem::Fn(func) = trait_item
                        && let Some(body) = &func.default
                    {
                        let method = func.sig.ident.to_string();
                        let mut prefix = vec![method.clone()];
                        syms.trait_defaults.insert((trait_name.clone(), method));
                        collect_nested_fns(body, &mut prefix, |nested| {
                            syms.trait_defaults.insert((trait_name.clone(), nested));
                        });
                    }
                }
            }
            syn::Item::Impl(imp) => collect_gap_impl(imp, syms),
            syn::Item::Macro(m) if m.mac.path.is_ident("macro_rules") => {
                let parser = |input: syn::parse::ParseStream<'_>| {
                    collect_macro_items(input, mod_path, types, syms)
                };
                drop(syn::parse::Parser::parse2(parser, m.mac.tokens.clone()));
            }
            _ => {}
        }
    }
}

fn build_gap_index(parsed_files: &[(String, syn::File)]) -> GapIndex {
    let mut types = BTreeSet::new();
    let mut traits = BTreeSet::new();
    let mut files = BTreeMap::new();
    for (relative, ast) in parsed_files {
        let mut mod_path = file_module_prefix(relative);
        let mut syms = GapFileSymbols::default();
        collect_gap_items(
            &ast.items,
            &mut mod_path,
            &mut types,
            &mut traits,
            &mut syms,
        );
        files.insert(relative.clone(), syms);
    }
    GapIndex {
        types,
        traits,
        files,
    }
}

/// Checks one `(file, symbol)` entry against `index` and returns the mismatch, if any.
fn check_known_gap_symbol(
    line_no: usize,
    file: &str,
    symbol: &str,
    syms: &GapFileSymbols,
    index: &GapIndex,
) -> Option<String> {
    let Some(rest) = symbol.strip_prefix('<') else {
        return (!syms.free_fns.contains(symbol))
            .then(|| format!("line {line_no}: `{file}` has no function `{symbol}`"));
    };
    let Some((header, method)) = rest.split_once(">::") else {
        return Some(format!(
            "line {line_no}: `{symbol}` is not a valid `<Type>::method` symbol"
        ));
    };
    if method.is_empty() {
        return Some(format!(
            "line {line_no}: `{symbol}` has an empty method name"
        ));
    }
    if let Some((type_path, trait_path)) = header.split_once(" as ") {
        if trait_path.starts_with("sisuc::") && !index.traits.contains(trait_path) {
            return Some(format!(
                "line {line_no}: trait `{trait_path}` is not defined at that path"
            ));
        }
        let trait_ident = trait_path.rsplit("::").next().unwrap_or(trait_path);
        let has_default = syms
            .trait_defaults
            .contains(&(trait_ident.to_owned(), method.to_owned()));
        if type_path.starts_with("sisuc::") {
            if !index.types.contains(type_path) {
                return Some(format!(
                    "line {line_no}: type `{type_path}` is not defined at that path"
                ));
            }
            let type_ident = type_path.rsplit("::").next().unwrap_or(type_path);
            let has_impl = syms.trait_methods.contains(&(
                type_ident.to_owned(),
                trait_ident.to_owned(),
                method.to_owned(),
            ));
            let has_derive = syms
                .derived_traits
                .contains(&(type_ident.to_owned(), trait_ident.to_owned()))
                && is_derived_method(trait_ident, method);
            return (!has_impl && !has_default && !has_derive).then(|| {
                format!(
                    "line {line_no}: `{file}` has no `{trait_ident}::{method}` impl or derive for \
                     `{type_ident}`"
                )
            });
        }
        let has_impl = syms
            .trait_impl_methods
            .contains(&(trait_ident.to_owned(), method.to_owned()));
        return (!has_impl && !has_default).then(|| {
            format!("line {line_no}: `{file}` has no `{trait_ident}::{method}` impl or default")
        });
    }
    if !index.types.contains(header) {
        return Some(format!(
            "line {line_no}: type `{header}` is not defined at that path"
        ));
    }
    let type_ident = header.rsplit("::").next().unwrap_or(header);
    (!syms
        .inherent_methods
        .contains(&(type_ident.to_owned(), method.to_owned())))
    .then(|| format!("line {line_no}: `{file}` has no inherent method `{type_ident}::{method}`"))
}

/// Checks every line of `fuzz/known_gaps.txt` against `index` and returns each mismatch.
fn check_known_gaps(text: &str, index: &GapIndex) -> Vec<String> {
    let mut errors = Vec::new();
    let mut seen_section = false;
    let mut seen_keys = BTreeSet::new();

    for (idx, line) in text.lines().enumerate() {
        let line_no = idx + 1;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("##") {
            if rest.trim().is_empty() {
                errors.push(format!("line {line_no}: section header needs a reason"));
            } else {
                seen_section = true;
            }
            continue;
        }
        if !seen_section {
            errors.push(format!(
                "line {line_no}: entry appears before any `##` section header"
            ));
            continue;
        }
        let Some((file, symbol)) = line.split_once('\t') else {
            errors.push(format!("line {line_no}: entry needs `<file><TAB><symbol>`"));
            continue;
        };
        if file.is_empty() || symbol.is_empty() || symbol.contains('\t') {
            errors.push(format!("line {line_no}: entry needs `<file><TAB><symbol>`"));
            continue;
        }
        if !seen_keys.insert((file, symbol)) {
            errors.push(format!(
                "line {line_no}: duplicate entry `{file}\t{symbol}`"
            ));
            continue;
        }
        let Some(syms) = index.files.get(file) else {
            errors.push(format!(
                "line {line_no}: `{file}` is not a non-test file under `crates/sisuc/src/`"
            ));
            continue;
        };
        if let Some(err) = check_known_gap_symbol(line_no, file, symbol, syms, index) {
            errors.push(err);
        }
    }

    errors
}

/// GIVEN every non-test file under `crates/sisuc/src/` and `fuzz/known_gaps.txt`
/// WHEN each known-gap row is resolved against the parsed syntax trees
/// THEN every file, type path, and function or method exists outside `#[cfg(test)]`
#[test]
fn known_gaps_should_name_existing_functions() {
    let src = sisuc_src();
    let parsed = non_test_files(&src, &[lib()]);
    let index = build_gap_index(&parsed);
    let known = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/known_gaps.txt");
    let text = fs::read_to_string(&known).expect("fuzz/known_gaps.txt should be readable");
    let errors = check_known_gaps(&text, &index);
    assert!(
        errors.is_empty(),
        "update stale entries in fuzz/known_gaps.txt:\n{}",
        errors.join("\n")
    );
}

fn synthetic_gap_index() -> GapIndex {
    let files = vec![
        (
            "check/infer.rs".to_owned(),
            syn::parse_file(
                "pub struct Table;
                 impl Table {
                     pub fn outer_method(&self) {
                         fn at() {}
                         at();
                     }
                     #[cfg(test)]
                     fn test_method(&self) {}
                 }
                 #[derive(Clone)]
                 pub struct Key;
                 pub trait Memo {
                     fn get(&self);
                     fn charge(&self) {
                         fn step() {}
                         step();
                     }
                     #[cfg(test)]
                     fn test_default(&self) {}
                 }
                 pub trait Payloads {
                     fn each(&self);
                 }
                 impl Memo for Key {
                     fn get(&self) {
                         fn own() {}
                         own();
                     }
                 }
                 impl Memo for FxHashMap<u32, u32> {
                     fn get(&self) {
                         fn far() {}
                         far();
                     }
                 }
                 impl Payloads for [Key] {
                     fn each(&self) {}
                 }
                 macro_rules! make_code {
                     () => {
                         #[derive(Debug)]
                         pub enum Code { A }
                         impl Code { pub fn explanation(self) {} }
                     };
                 }
                 impl PartialEq for Key {
                     fn eq(&self, _: &Self) -> bool { true }
                 }
                 pub fn outer() {
                     fn inner_fn() {}
                     inner_fn();
                 }
                 mod inner {
                     pub struct Helper;
                     impl Helper { pub fn run(&self) {} }
                 }
                 #[cfg(test)]
                 fn test_only() {}",
            )
            .expect("synthetic infer.rs should parse"),
        ),
        (
            "check/infer/sub.rs".to_owned(),
            syn::parse_file(
                "pub struct Moved;
                 impl Moved { pub fn work(&self) {} }
                 impl Table { pub fn moved_method(&self) {} }
                 pub fn moved_free() {}",
            )
            .expect("synthetic sub.rs should parse"),
        ),
    ];
    build_gap_index(&files)
}

/// GIVEN synthetic `sisuc` modules and a `known_gaps.txt` with valid and stale entries
/// WHEN `check_known_gaps` validates the list
/// THEN valid function, method, trait, default, derived, and macro rows pass and stale rows fail
#[test]
fn known_gaps_guard_should_reject_stale_files_types_and_functions() {
    let index = synthetic_gap_index();

    let valid = "\
## Valid entries
check/infer.rs\t<sisuc::check::infer::Code>::explanation
check/infer.rs\t<sisuc::check::infer::Code as core::fmt::Debug>::fmt
check/infer.rs\t<sisuc::check::infer::Key as core::cmp::PartialEq>::eq
check/infer.rs\t<sisuc::check::infer::Key as core::clone::Clone>::clone
check/infer.rs\t<sisuc::check::infer::inner::Helper>::run
check/infer.rs\tsisuc::check::infer::outer::inner_fn
check/infer.rs\t<sisuc::check::infer::Table>::outer_method::at
check/infer.rs\t<sisuc::check::infer::Key as sisuc::check::infer::Memo>::charge
check/infer.rs\t<sisuc::check::infer::Key as sisuc::check::infer::Memo>::get::own
check/infer.rs\t<std::collections::hash::map::HashMap as sisuc::check::infer::Memo>::get
check/infer.rs\t<std::collections::hash::map::HashMap as sisuc::check::infer::Memo>::get::far
check/infer.rs\t<std::collections::hash::map::HashMap as sisuc::check::infer::Memo>::charge
check/infer.rs\t<std::collections::hash::map::HashMap as sisuc::check::infer::Memo>::charge::step
check/infer.rs\t<[sisuc::check::infer::Key] as sisuc::check::infer::Payloads>::each
check/infer/sub.rs\t<sisuc::check::infer::Table>::moved_method
check/infer/sub.rs\t<sisuc::check::infer::sub::Moved>::work
check/infer/sub.rs\tsisuc::check::infer::sub::moved_free
";
    assert_eq!(check_known_gaps(valid, &index), Vec::<String>::new());

    let stale = "\
check/infer.rs\t<sisuc::check::infer::Table>::moved_method
##
## Broken entries
no_tab_here
check/infer.rs\tsisuc::check::infer::outer\textra
check/missing.rs\tsisuc::check::missing::f
check/infer.rs\t<sisuc::check::infer::Table>
check/infer.rs\t<sisuc::check::infer::Table>::
check/infer.rs\tsisuc::check::infer::test_only
check/infer.rs\t<sisuc::check::infer::Table>::test_method
check/infer.rs\t<sisuc::check::infer::Table>::moved_method
check/infer/sub.rs\t<sisuc::check::infer::Moved>::work
check/infer.rs\t<sisuc::check::Key as core::cmp::PartialEq>::eq
check/infer.rs\t<std::collections::hash::map::HashMap as sisuc::check::Memo>::get
check/infer.rs\t<std::collections::hash::map::HashMap as sisuc::check::infer::Memo>::missing
check/infer.rs\t<std::collections::hash::map::HashMap as sisuc::check::infer::Memo>::test_default
check/infer/sub.rs\tsisuc::check::infer::moved_free
check/infer.rs\t<sisuc::check::infer::Key as core::hash::Hash>::hash
check/infer.rs\t<sisuc::check::infer::Key as core::clone::Clone>::no_such_method
check/infer/sub.rs\tsisuc::check::infer::sub::moved_free
check/infer/sub.rs\tsisuc::check::infer::sub::moved_free
";
    let errors = check_known_gaps(stale, &index);
    assert_eq!(errors.len(), 19, "unexpected errors: {errors:?}");
    assert!(errors[0].contains("before any `##`"));
    assert!(errors[1].contains("needs a reason"));
    assert!(errors[2].contains("<file><TAB><symbol>"));
    assert!(errors[3].contains("<file><TAB><symbol>"));
    assert!(errors[4].contains("check/missing.rs"));
    assert!(errors[5].contains("not a valid `<Type>::method`"));
    assert!(errors[6].contains("empty method name"));
    assert!(errors[7].contains("test_only"));
    assert!(errors[8].contains("Table::test_method"));
    assert!(errors[9].contains("Table::moved_method"));
    assert!(errors[10].contains("sisuc::check::infer::Moved"));
    assert!(errors[11].contains("sisuc::check::Key"));
    assert!(errors[12].contains("sisuc::check::Memo"));
    assert!(errors[13].contains("Memo::missing"));
    assert!(errors[14].contains("Memo::test_default"));
    assert!(errors[15].contains("sisuc::check::infer::moved_free"));
    assert!(errors[16].contains("Hash::hash"));
    assert!(errors[17].contains("Clone::no_such_method"));
    assert!(errors[18].contains("duplicate"));
}
