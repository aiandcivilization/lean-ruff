//! Workspace import graph, bitset transitive closure and symbol index.
//!
//! The index is the only stateful part of the functional core. It is built
//! once from `.lake/packages/*` and the local `lean/` tree, cached with
//! `bincode`, and invalidated by the Lake manifest or by a local source change.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use ignore::WalkBuilder;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::metadata;
use crate::olean::{self, ModuleFlags};

pub type ModuleId = u32;
pub type SymbolId = u32;

/// One module: its name, its source file and the `.olean` Lake builds from it.
type ModuleSource = (String, PathBuf, PathBuf);

const CACHE_VERSION: u32 = 7;

/// A compact set of module ids, one bit per module.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BitSet {
    words: Vec<u64>,
}

impl BitSet {
    #[must_use]
    pub fn new(bits: usize) -> Self {
        Self {
            words: vec![0; bits.div_ceil(64)],
        }
    }

    #[inline]
    pub fn insert(&mut self, bit: ModuleId) {
        let index = (bit as usize) >> 6;
        if index >= self.words.len() {
            self.words.resize(index + 1, 0);
        }
        self.words[index] |= 1u64 << (bit & 63);
    }

    #[inline]
    pub fn remove(&mut self, bit: ModuleId) {
        let index = (bit as usize) >> 6;
        if let Some(word) = self.words.get_mut(index) {
            *word &= !(1u64 << (bit & 63));
        }
    }

    #[inline]
    #[must_use]
    pub fn contains(&self, bit: ModuleId) -> bool {
        let index = (bit as usize) >> 6;
        self.words
            .get(index)
            .is_some_and(|word| (word >> (bit & 63)) & 1 != 0)
    }

    #[inline]
    pub fn or_assign(&mut self, other: &Self) {
        if other.words.len() > self.words.len() {
            self.words.resize(other.words.len(), 0);
        }
        for (left, right) in self.words.iter_mut().zip(&other.words) {
            *left |= *right;
        }
    }

    #[must_use]
    pub fn and_not(&self, other: &Self) -> Self {
        let mut output = self.clone();
        for (left, right) in output.words.iter_mut().zip(&other.words) {
            *left &= !*right;
        }
        output
    }

    #[must_use]
    pub fn count_ones(&self) -> u32 {
        self.words.iter().map(|word| word.count_ones()).sum()
    }

    pub fn iter_ones(&self) -> impl Iterator<Item = ModuleId> + '_ {
        self.words
            .iter()
            .enumerate()
            .flat_map(|(word_index, word)| {
                let base = (word_index * 64) as u32;
                let word = *word;
                (0..64u32).filter_map(move |bit| {
                    if word & (1u64 << bit) != 0 {
                        Some(base + bit)
                    } else {
                        None
                    }
                })
            })
    }
}

/// The complete workspace index.
#[derive(Debug, Serialize, Deserialize)]
pub struct WorkspaceIndex {
    pub cache_version: u32,
    pub manifest_hash: String,
    pub local_fingerprint: String,
    pub id_to_module: Vec<String>,
    pub module_to_id: HashMap<String, ModuleId>,
    /// `strict_ancestors[u]` contains every module reachable from `u` by
    /// following imports, excluding `u` itself.
    pub strict_ancestors: Vec<BitSet>,
    pub module_weight: Vec<u32>,
    /// Unique symbol names. The index in this vector is the `SymbolId`.
    /// The first `package_symbol_count` entries are sorted and binary-searched.
    pub symbols: Vec<String>,
    /// Number of package symbols at the start of `symbols`.
    #[serde(skip)]
    pub package_symbol_count: usize,
    /// Local symbols appended after the package prefix.
    #[serde(skip)]
    pub local_symbol_to_id: HashMap<String, SymbolId>,
    pub module_symbols: Vec<Vec<SymbolId>>,
    pub module_has_instance: Vec<bool>,
    pub module_has_notation: Vec<bool>,
    /// True when the module's built `.olean` exists in the workspace. An
    /// umbrella split must not add a module Lean cannot load.
    pub module_has_olean: Vec<bool>,
    /// Capabilities read from the module's `.olean` extension table.
    pub module_flags: Vec<ModuleFlags>,
    /// Lightest module exporting each symbol; `u32::MAX` when unknown.
    pub symbol_to_lightest_module: Vec<ModuleId>,
    /// Symbols exported by more than one module.
    pub ambiguous_symbols: BitSet,
    /// Old symbol id -> new symbol id from `@[deprecated]`.
    pub deprecated_renames: HashMap<SymbolId, SymbolId>,
    /// Symbol ids grouped by their last namespace.
    pub symbols_by_namespace: HashMap<String, Vec<SymbolId>>,
}

impl WorkspaceIndex {
    #[must_use]
    pub fn empty() -> Self {
        Self {
            cache_version: CACHE_VERSION,
            manifest_hash: String::new(),
            local_fingerprint: String::new(),
            id_to_module: Vec::new(),
            module_to_id: HashMap::new(),
            strict_ancestors: Vec::new(),
            module_weight: Vec::new(),
            symbols: Vec::new(),
            package_symbol_count: 0,
            local_symbol_to_id: HashMap::new(),
            module_symbols: Vec::new(),
            module_has_instance: Vec::new(),
            module_has_notation: Vec::new(),
            module_has_olean: Vec::new(),
            module_flags: Vec::new(),
            symbol_to_lightest_module: Vec::new(),
            ambiguous_symbols: BitSet::default(),
            deprecated_renames: HashMap::new(),
            symbols_by_namespace: HashMap::new(),
        }
    }

    /// Load a fresh package cache and merge the local `lean/` tree.
    ///
    /// The package cache is keyed only on the Lake manifest and toolchain.
    /// Editing or creating a file under `lean/` invalidates the local merge,
    /// never the package cache.
    #[must_use]
    pub fn load_or_build(repo_root: &Path) -> Self {
        let manifest_hash = hash_inputs(repo_root);
        let cache_path = cache_path(repo_root);

        let packages = match fs::read(&cache_path) {
            Ok(bytes) => match zstd::stream::decode_all(bytes.as_slice())
                .ok()
                .and_then(|decoded| bincode::deserialize::<Self>(&decoded).ok())
            {
                Some(mut cached)
                    if cached.cache_version == CACHE_VERSION
                        && cached.manifest_hash == manifest_hash =>
                {
                    cached.rebuild_symbol_map();
                    cached
                }
                _ => Self::build_packages_and_save(repo_root, manifest_hash, &cache_path),
            },
            Err(_) => Self::build_packages_and_save(repo_root, manifest_hash, &cache_path),
        };

        let local = scan_local(repo_root);
        merge_local(packages, local, local_fingerprint(repo_root))
    }

    /// Rebuild without touching the cache.
    #[must_use]
    pub fn build(repo_root: &Path) -> Self {
        let packages = Self::build_packages(repo_root);
        let local = scan_local(repo_root);
        merge_local(packages, local, local_fingerprint(repo_root))
    }

    fn build_packages(repo_root: &Path) -> Self {
        Self::build_from_modules(
            collect_package_modules(repo_root),
            hash_inputs(repo_root),
            String::new(),
        )
    }

    fn build_packages_and_save(repo_root: &Path, manifest_hash: String, cache_path: &Path) -> Self {
        let index = Self::build_from_modules(
            collect_package_modules(repo_root),
            manifest_hash,
            String::new(),
        );
        if let Some(parent) = cache_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(encoded) = bincode::serialize(&index) {
            if let Ok(compressed) = zstd::stream::encode_all(encoded.as_slice(), 10) {
                let _ = fs::write(cache_path, compressed);
            }
        }
        index
    }

    fn build_from_modules(
        modules: Vec<ModuleSource>,
        manifest_hash: String,
        local_fingerprint: String,
    ) -> Self {
        let parsed: Vec<(String, metadata::FileMetadata, ModuleFlags, bool)> = modules
            .par_iter()
            .map(|(module, path, olean_path)| {
                // The compiled module is the source of truth: it lists every
                // exported constant, including generated ones (to_additive,
                // deriving, simp lemmas), plus the extension table. The source
                // scan stays as a fallback when no .olean is available.
                if let Some(summary) = olean::read_summary(olean_path) {
                    let metadata = metadata::FileMetadata {
                        imports: summary.imports,
                        declarations: summary.declarations,
                        deprecated: summary.aliases,
                        has_instance: summary.flags.contains(ModuleFlags::HAS_INSTANCE),
                        has_notation: summary.flags.contains(ModuleFlags::HAS_NOTATION),
                    };
                    return (module.clone(), metadata, summary.flags, true);
                }
                let source = fs::read_to_string(path).unwrap_or_default();
                (
                    module.clone(),
                    metadata::scan(&source),
                    ModuleFlags::default(),
                    false,
                )
            })
            .collect();

        let module_count = parsed.len();
        let id_to_module: Vec<String> = parsed.iter().map(|(name, ..)| name.clone()).collect();
        let module_to_id: HashMap<String, ModuleId> = id_to_module
            .iter()
            .enumerate()
            .map(|(id, name)| (name.clone(), id as ModuleId))
            .collect();

        let mut direct: Vec<Vec<ModuleId>> = vec![Vec::new(); module_count];
        for (id, (_, file, ..)) in parsed.iter().enumerate() {
            for import in &file.imports {
                if let Some(&target) = module_to_id.get(import) {
                    if target != id as ModuleId {
                        direct[id].push(target);
                    }
                }
            }
            direct[id].sort_unstable();
            direct[id].dedup();
        }

        let strict_ancestors = compute_ancestors(&direct);
        let module_weight: Vec<u32> = strict_ancestors.iter().map(BitSet::count_ones).collect();

        let mut all_symbols: HashSet<String> = HashSet::new();
        for (_, file, ..) in &parsed {
            for symbol in &file.declarations {
                all_symbols.insert(symbol.clone());
            }
        }
        let mut symbols: Vec<String> = all_symbols.into_iter().collect();
        symbols.sort_unstable();
        let parsed_symbol_count = symbols.len();
        let symbol_to_id: HashMap<String, SymbolId> = symbols
            .iter()
            .enumerate()
            .map(|(id, symbol)| (symbol.clone(), id as SymbolId))
            .collect();

        let module_symbols: Vec<Vec<SymbolId>> = parsed
            .iter()
            .map(|(_, file, ..)| {
                let mut ids: Vec<SymbolId> = file
                    .declarations
                    .iter()
                    .filter_map(|symbol| symbol_to_id.get(symbol).copied())
                    .collect();
                ids.sort_unstable();
                ids.dedup();
                ids
            })
            .collect();

        let mut symbol_to_lightest_module: Vec<ModuleId> = vec![u32::MAX; symbols.len()];
        let mut ambiguous_symbols = BitSet::new(symbols.len());
        for (module_id, ids) in module_symbols.iter().enumerate() {
            let weight = module_weight[module_id];
            for &symbol_id in ids {
                let current = symbol_to_lightest_module[symbol_id as usize];
                if current == u32::MAX {
                    symbol_to_lightest_module[symbol_id as usize] = module_id as ModuleId;
                } else {
                    ambiguous_symbols.insert(symbol_id);
                    if weight < module_weight[current as usize] {
                        symbol_to_lightest_module[symbol_id as usize] = module_id as ModuleId;
                    }
                }
            }
        }

        let mut symbols_by_namespace: HashMap<String, Vec<SymbolId>> = HashMap::new();
        for (id, symbol) in symbols.iter().enumerate() {
            if let Some((namespace, _)) = symbol.rsplit_once('.') {
                symbols_by_namespace
                    .entry(namespace.to_string())
                    .or_default()
                    .push(id as SymbolId);
            }
        }
        for ids in symbols_by_namespace.values_mut() {
            ids.sort_unstable();
            ids.dedup();
        }

        let mut deprecated_renames = HashMap::new();
        for (_, file, ..) in &parsed {
            for (old_name, new_name) in &file.deprecated {
                if let (Some(&old_id), Some(&new_id)) =
                    (symbol_to_id.get(old_name), symbol_to_id.get(new_name))
                {
                    if old_id != new_id {
                        deprecated_renames.insert(old_id, new_id);
                    }
                }
            }
        }

        Self {
            cache_version: CACHE_VERSION,
            manifest_hash,
            local_fingerprint,
            id_to_module,
            module_to_id,
            strict_ancestors,
            module_weight,
            symbols,
            package_symbol_count: parsed_symbol_count,
            local_symbol_to_id: HashMap::new(),
            module_symbols,
            module_has_instance: parsed
                .iter()
                .map(|(_, file, ..)| file.has_instance)
                .collect(),
            module_has_notation: parsed
                .iter()
                .map(|(_, file, ..)| file.has_notation)
                .collect(),
            module_has_olean: modules
                .iter()
                .map(|(_, _, olean_path)| olean_path.is_file())
                .collect(),
            module_flags: parsed.iter().map(|(_, _, flags, _)| *flags).collect(),
            symbol_to_lightest_module,
            ambiguous_symbols,
            deprecated_renames,
            symbols_by_namespace,
        }
    }

    #[must_use]
    pub fn module_name(&self, id: ModuleId) -> &str {
        self.id_to_module
            .get(id as usize)
            .map_or("", String::as_str)
    }

    #[must_use]
    pub fn symbol_id(&self, symbol: &str) -> Option<SymbolId> {
        if let Some(&id) = self.local_symbol_to_id.get(symbol) {
            return Some(id);
        }
        let prefix = self
            .symbols
            .get(..self.package_symbol_count)
            .unwrap_or(self.symbols.as_slice());
        prefix
            .binary_search_by(|candidate| candidate.as_str().cmp(symbol))
            .ok()
            .map(|index| index as SymbolId)
    }

    #[must_use]
    pub fn symbol_name(&self, id: SymbolId) -> &str {
        self.symbols.get(id as usize).map_or("", String::as_str)
    }

    #[must_use]
    pub fn knows_symbol(&self, symbol: &str) -> bool {
        self.symbol_id(symbol).is_some()
    }

    /// Rebuild the lookup after loading a package-only cache.
    pub fn rebuild_symbol_map(&mut self) {
        self.package_symbol_count = self.symbols.len();
        self.local_symbol_to_id.clear();
    }

    /// Return the lightest module exporting `symbol`, unless a short name is
    /// ambiguous across several modules.
    #[must_use]
    pub fn provider_of(&self, symbol: &str) -> Option<ModuleId> {
        let symbol_id = self.symbol_id(symbol)?;
        if !symbol.contains('.') && self.ambiguous_symbols.contains(symbol_id) {
            return None;
        }
        let module = *self.symbol_to_lightest_module.get(symbol_id as usize)?;
        (module != u32::MAX).then_some(module)
    }

    #[must_use]
    pub fn closest_qualified_symbol(&self, missing: &str) -> Option<String> {
        let (namespace, target) = missing.rsplit_once('.')?;
        if target.is_empty() {
            return None;
        }
        let mut best: Option<(usize, usize, &str)> = None;
        let candidate_ids: Vec<SymbolId> = self
            .symbols_by_namespace
            .get(namespace)
            .cloned()
            .unwrap_or_else(|| (0..self.symbols.len() as SymbolId).collect());
        for id in candidate_ids {
            let Some(candidate) = self.symbols.get(id as usize).map(String::as_str) else {
                continue;
            };
            let Some(short) = candidate
                .strip_prefix(namespace)
                .and_then(|value| value.strip_prefix('.'))
            else {
                continue;
            };
            if short == target || short.len().abs_diff(target.len()) > 3 {
                continue;
            }
            let distance = levenshtein(target, short);
            if distance > 2 {
                continue;
            }
            let rank = (distance, short.len(), candidate);
            if best.is_none_or(|current| rank < current) {
                best = Some(rank);
            }
        }
        best.map(|(_, _, symbol)| symbol.to_string())
    }

    #[cfg(test)]
    pub(crate) fn synthetic(symbols: &[&str]) -> Self {
        let mut index = Self::empty();
        let mut names: Vec<String> = symbols.iter().map(|symbol| (*symbol).to_string()).collect();
        names.sort_unstable();
        names.dedup();
        index.symbols = names;
        index.package_symbol_count = index.symbols.len();
        index.symbol_to_lightest_module = vec![0; index.symbols.len()];
        index.ambiguous_symbols = BitSet::new(index.symbols.len());
        index
    }
}

struct LocalModule {
    name: String,
    metadata: metadata::FileMetadata,
    has_olean: bool,
}

fn scan_local(repo_root: &Path) -> Vec<LocalModule> {
    collect_local_modules(repo_root)
        .par_iter()
        .map(|(name, path, olean)| {
            let source = fs::read_to_string(path).unwrap_or_default();
            LocalModule {
                name: name.clone(),
                metadata: metadata::scan(&source),
                has_olean: olean.is_file(),
            }
        })
        .collect()
}

fn merge_local(
    mut packages: WorkspaceIndex,
    local: Vec<LocalModule>,
    local_fingerprint: String,
) -> WorkspaceIndex {
    if local.is_empty() {
        packages.local_fingerprint = local_fingerprint;
        return packages;
    }
    let package_count = packages.id_to_module.len();
    let local_count = local.len();
    let total = package_count + local_count;
    let package_symbol_count = packages.symbols.len();

    // Append the symbols declared by local modules. Package ids are preserved
    // so every cached bitset and symbol id stays valid.
    for module in &local {
        for symbol in &module.metadata.declarations {
            if packages.symbol_id(symbol).is_none() {
                let id = packages.symbols.len() as SymbolId;
                packages.symbols.push(symbol.clone());
                packages.local_symbol_to_id.insert(symbol.clone(), id);
                packages.symbol_to_lightest_module.push(u32::MAX);
            }
        }
    }

    packages
        .id_to_module
        .extend(local.iter().map(|module| module.name.clone()));
    for (offset, module) in local.iter().enumerate() {
        let id = (package_count + offset) as ModuleId;
        packages.module_to_id.insert(module.name.clone(), id);
        let mut ids: Vec<SymbolId> = module
            .metadata
            .declarations
            .iter()
            .filter_map(|symbol| packages.symbol_id(symbol))
            .collect();
        ids.sort_unstable();
        ids.dedup();
        packages.module_symbols.push(ids);
        packages
            .module_has_instance
            .push(module.metadata.has_instance);
        packages
            .module_has_notation
            .push(module.metadata.has_notation);
        packages.module_has_olean.push(module.has_olean);
        packages.module_flags.push(ModuleFlags::default());
        packages.strict_ancestors.push(BitSet::new(total));
        packages.module_weight.push(0);
    }

    let mut local_adj: Vec<Vec<ModuleId>> = vec![Vec::new(); local_count];
    for (offset, module) in local.iter().enumerate() {
        let self_id = (package_count + offset) as ModuleId;
        for import in &module.metadata.imports {
            if let Some(&target) = packages.module_to_id.get(import) {
                if target != self_id {
                    local_adj[offset].push(target);
                }
            }
        }
        local_adj[offset].sort_unstable();
        local_adj[offset].dedup();
    }

    let mut reverse: Vec<Vec<ModuleId>> = vec![Vec::new(); local_count];
    let mut out_degree = vec![0usize; local_count];
    for (offset, imports) in local_adj.iter().enumerate() {
        for &target in imports {
            if target as usize >= package_count {
                out_degree[offset] += 1;
                reverse[target as usize - package_count].push(offset as ModuleId);
            }
        }
    }
    let mut queue: VecDeque<usize> = (0..local_count)
        .filter(|&index| out_degree[index] == 0)
        .collect();
    let mut order = Vec::with_capacity(local_count);
    let mut processed = vec![false; local_count];
    while let Some(node) = queue.pop_front() {
        order.push(node);
        processed[node] = true;
        for &dependent in &reverse[node] {
            let dependent = dependent as usize;
            out_degree[dependent] -= 1;
            if out_degree[dependent] == 0 {
                queue.push_back(dependent);
            }
        }
    }

    for node in order {
        let mut ancestors = BitSet::new(total);
        for &import in &local_adj[node] {
            ancestors.insert(import);
            let imported_ancestors = packages.strict_ancestors[import as usize].clone();
            ancestors.or_assign(&imported_ancestors);
        }
        let id = package_count + node;
        packages.module_weight[id] = ancestors.count_ones();
        packages.strict_ancestors[id] = ancestors;
    }

    // A local import cycle is invalid Lean, but a broken workspace must still
    // produce a usable index. Reachability is a safe fallback.
    for node in 0..local_count {
        if processed[node] {
            continue;
        }
        let mut visited = BitSet::new(total);
        let mut expanded = BitSet::new(local_count);
        let mut stack: Vec<usize> = local_adj[node].iter().map(|id| *id as usize).collect();
        while let Some(current) = stack.pop() {
            if visited.contains(current as ModuleId) {
                continue;
            }
            visited.insert(current as ModuleId);
            if current >= package_count {
                let local_index = current - package_count;
                if expanded.contains(local_index as ModuleId) {
                    continue;
                }
                expanded.insert(local_index as ModuleId);
                stack.extend(local_adj[local_index].iter().map(|id| *id as usize));
            } else {
                let package_ancestors = packages.strict_ancestors[current].clone();
                visited.or_assign(&package_ancestors);
            }
        }
        visited.remove((package_count + node) as ModuleId);
        let id = package_count + node;
        packages.module_weight[id] = visited.count_ones();
        packages.strict_ancestors[id] = visited;
    }

    for offset in 0..local_count {
        let id = (package_count + offset) as ModuleId;
        let weight = packages.module_weight[id as usize];
        let symbol_ids = packages.module_symbols[id as usize].clone();
        for symbol_id in symbol_ids {
            let current = packages.symbol_to_lightest_module[symbol_id as usize];
            if current == u32::MAX {
                packages.symbol_to_lightest_module[symbol_id as usize] = id;
            } else {
                packages.ambiguous_symbols.insert(symbol_id);
                if weight < packages.module_weight[current as usize] {
                    packages.symbol_to_lightest_module[symbol_id as usize] = id;
                }
            }
        }
    }

    for offset in 0..(packages.symbols.len() - package_symbol_count) {
        let id = (package_symbol_count + offset) as SymbolId;
        let symbol = &packages.symbols[id as usize];
        if let Some((namespace, _)) = symbol.rsplit_once('.') {
            packages
                .symbols_by_namespace
                .entry(namespace.to_string())
                .or_default()
                .push(id);
        }
    }
    for module in &local {
        for (old_name, new_name) in &module.metadata.deprecated {
            if let (Some(old_id), Some(new_id)) =
                (packages.symbol_id(old_name), packages.symbol_id(new_name))
            {
                if old_id != new_id {
                    packages.deprecated_renames.insert(old_id, new_id);
                }
            }
        }
    }
    for ids in packages.symbols_by_namespace.values_mut() {
        ids.sort_unstable();
        ids.dedup();
    }

    packages.local_fingerprint = local_fingerprint;
    packages
}

fn cache_path(repo_root: &Path) -> PathBuf {
    repo_root.join(".autoresearch").join("lean_ruff_index.bin")
}

fn collect_package_modules(repo_root: &Path) -> Vec<ModuleSource> {
    let packages = repo_root.join(".lake").join("packages");
    let mut roots: Vec<(PathBuf, PathBuf, PathBuf)> = Vec::new();
    if let Ok(entries) = fs::read_dir(&packages) {
        let mut package_roots: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect();
        package_roots.sort();
        for root in package_roots {
            roots.push((
                root.clone(),
                root.clone(),
                root.join(".lake").join("build").join("lib").join("lean"),
            ));
        }
    }
    collect_from_roots(roots)
}

fn collect_local_modules(repo_root: &Path) -> Vec<ModuleSource> {
    let local = repo_root.join("lean");
    if !local.is_dir() {
        return Vec::new();
    }
    collect_from_roots(vec![(
        local.clone(),
        local,
        repo_root
            .join(".lake")
            .join("build")
            .join("lib")
            .join("lean"),
    )])
}

fn collect_from_roots(roots: Vec<(PathBuf, PathBuf, PathBuf)>) -> Vec<ModuleSource> {
    let mut modules: HashMap<String, (PathBuf, PathBuf)> = HashMap::new();
    for (search_root, module_root, build_root) in roots {
        let walker = WalkBuilder::new(&search_root)
            .hidden(false)
            .follow_links(true)
            .filter_entry(|entry| !is_skipped(entry.path()))
            .build();
        for entry in walker.flatten() {
            let path = entry.path();
            if !path.is_file() || path.extension().and_then(|value| value.to_str()) != Some("lean")
            {
                continue;
            }
            let Ok(relative) = path.strip_prefix(&module_root) else {
                continue;
            };
            let module = relative
                .with_extension("")
                .components()
                .map(|component| component.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join(".");
            let olean = build_root.join(relative).with_extension("olean");
            modules
                .entry(module)
                .or_insert_with(|| (path.to_path_buf(), olean));
        }
    }

    let mut modules: Vec<ModuleSource> = modules
        .into_iter()
        .map(|(module, (path, olean))| (module, path, olean))
        .collect();
    modules.sort_by(|left, right| left.0.cmp(&right.0));
    modules
}

fn is_skipped(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            matches!(
                name,
                ".git"
                    | ".lake"
                    | ".venv"
                    | "build"
                    | "target"
                    | "node_modules"
                    | "__pycache__"
                    | ".pytest_cache"
                    | ".ruff_cache"
            )
        })
}

fn compute_ancestors(direct: &[Vec<ModuleId>]) -> Vec<BitSet> {
    let count = direct.len();
    let mut reverse: Vec<Vec<ModuleId>> = vec![Vec::new(); count];
    let mut out_degree = vec![0usize; count];
    for (source, imports) in direct.iter().enumerate() {
        out_degree[source] = imports.len();
        for &target in imports {
            reverse[target as usize].push(source as ModuleId);
        }
    }

    let mut queue: VecDeque<usize> = out_degree
        .iter()
        .enumerate()
        .filter_map(|(id, degree)| (*degree == 0).then_some(id))
        .collect();
    let mut order = Vec::with_capacity(count);
    while let Some(node) = queue.pop_front() {
        order.push(node);
        for &dependent in &reverse[node] {
            let dependent = dependent as usize;
            out_degree[dependent] -= 1;
            if out_degree[dependent] == 0 {
                queue.push_back(dependent);
            }
        }
    }

    let mut ancestors: Vec<BitSet> = vec![BitSet::new(count); count];
    let mut processed = vec![false; count];
    for &node in &order {
        processed[node] = true;
        for &import in &direct[node] {
            ancestors[node].insert(import);
            let imported_ancestors = ancestors[import as usize].clone();
            ancestors[node].or_assign(&imported_ancestors);
        }
    }

    // Import cycles violate Lean's module rules, but a broken workspace must
    // still produce a usable index. Reachability is a safe fallback.
    for node in 0..count {
        if processed[node] {
            continue;
        }
        let mut visited = BitSet::new(count);
        let mut stack = vec![node];
        while let Some(current) = stack.pop() {
            for &import in &direct[current] {
                if !visited.contains(import) {
                    visited.insert(import);
                    stack.push(import as usize);
                }
            }
        }
        visited.remove(node as ModuleId);
        ancestors[node] = visited;
    }

    ancestors
}

fn hash_inputs(repo_root: &Path) -> String {
    let mut hasher = Sha256::new();
    hasher.update(CACHE_VERSION.to_le_bytes());
    for name in [
        "lake-manifest.json",
        "lean-toolchain",
        "lakefile.toml",
        "lakefile.lean",
    ] {
        if let Ok(bytes) = fs::read(repo_root.join(name)) {
            hasher.update(bytes);
        }
    }
    format!("{:x}", hasher.finalize())
}

fn local_fingerprint(repo_root: &Path) -> String {
    let local = repo_root.join("lean");
    if !local.is_dir() {
        return String::new();
    }
    let mut entries: Vec<(String, u128, u64)> = WalkBuilder::new(&local)
        .hidden(false)
        .follow_links(true)
        .build()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if !path.is_file() || path.extension().and_then(|value| value.to_str()) != Some("lean")
            {
                return None;
            }
            let relative = path
                .strip_prefix(&local)
                .ok()?
                .to_string_lossy()
                .into_owned();
            let metadata = entry.metadata().ok()?;
            let modified = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |duration| duration.as_nanos());
            Some((relative, modified, metadata.len()))
        })
        .collect();
    entries.sort();

    let mut hasher = Sha256::new();
    for (path, modified, length) in entries {
        hasher.update(path.as_bytes());
        hasher.update(modified.to_le_bytes());
        hasher.update(length.to_le_bytes());
    }
    format!("{:x}", hasher.finalize())
}

fn levenshtein(left: &str, right: &str) -> usize {
    let left: Vec<char> = left.chars().collect();
    let right: Vec<char> = right.chars().collect();
    let mut previous: Vec<usize> = (0..=right.len()).collect();
    let mut current = vec![0usize; right.len() + 1];
    for (row, left_char) in left.iter().enumerate() {
        current[0] = row + 1;
        for (column, right_char) in right.iter().enumerate() {
            let cost = usize::from(left_char != right_char);
            current[column + 1] = (previous[column + 1] + 1)
                .min(current[column] + 1)
                .min(previous[column] + cost);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[right.len()]
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;

    fn write(root: &Path, relative: &str, content: &str) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, content).expect("write");
    }

    fn workspace() -> TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        write(
            root,
            ".lake/packages/mathlib/Mathlib/Data/Real/Basic.lean",
            "import Mathlib.Data.Int.Basic\ntheorem real_foo : True := trivial\n",
        );
        write(
            root,
            ".lake/packages/mathlib/Mathlib/Data/Int/Basic.lean",
            "theorem int_foo : True := trivial\n",
        );
        write(
            root,
            ".lake/packages/mathlib/Mathlib/Tactic/Ring.lean",
            "import Mathlib.Data.Int.Basic\ntheorem ring_foo : True := trivial\n",
        );
        write(
            root,
            "lean/Core/Example.lean",
            "import Mathlib.Data.Real.Basic\ntheorem local_foo : True := trivial\n",
        );
        dir
    }

    #[test]
    fn builds_transitive_closure() {
        let dir = workspace();
        let index = WorkspaceIndex::build(dir.path());
        let real = index.module_to_id["Mathlib.Data.Real.Basic"];
        let int = index.module_to_id["Mathlib.Data.Int.Basic"];
        assert!(index.strict_ancestors[real as usize].contains(int));
        assert_eq!(index.module_weight[real as usize], 1);
    }

    #[test]
    fn finds_the_lightest_provider() {
        let dir = workspace();
        let index = WorkspaceIndex::build(dir.path());
        let provider = index.provider_of("int_foo");
        assert_eq!(provider, Some(index.module_to_id["Mathlib.Data.Int.Basic"]));
    }

    #[test]
    fn package_cache_survives_local_changes() {
        let dir = workspace();
        let root = dir.path();
        let first = WorkspaceIndex::load_or_build(root);
        assert!(first.knows_symbol("local_foo"));

        write(
            root,
            "lean/Core/Example.lean",
            "import Mathlib.Data.Real.Basic\ntheorem local_bar : True := trivial\n",
        );
        let second = WorkspaceIndex::load_or_build(root);
        assert!(second.knows_symbol("local_bar"));
        assert!(second
            .id_to_module
            .iter()
            .any(|module| module == "Core.Example"));

        let bytes = fs::read(cache_path(root)).expect("package cache");
        let decoded = zstd::stream::decode_all(bytes.as_slice()).expect("decompress cache");
        let cached: WorkspaceIndex = bincode::deserialize(&decoded).expect("decode cache");
        assert!(
            !cached
                .id_to_module
                .iter()
                .any(|module| module == "Core.Example"),
            "the disk cache must contain packages only"
        );
    }

    #[test]
    fn bitset_operations_are_consistent() {
        let mut left = BitSet::new(130);
        left.insert(1);
        left.insert(64);
        left.insert(129);
        assert_eq!(left.count_ones(), 3);
        assert!(left.contains(64));
        let mut right = BitSet::new(130);
        right.insert(64);
        let difference = left.and_not(&right);
        assert!(difference.contains(1));
        assert!(!difference.contains(64));
        assert!(difference.contains(129));
    }
}
