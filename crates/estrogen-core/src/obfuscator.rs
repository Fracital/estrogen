//! The obfuscator: walk a built directory and run the passes over it.
//!
//! [`Obfuscator`] holds the run [`Options`] and drives the work. It walks a
//! directory, reads each file, decides eligibility with [`crate::walk`], runs
//! the passes for the file's kind, splices their edits into the source, and
//! writes the result back in place. Files are independent, so a directory is
//! processed in parallel with rayon, sized by [`Options::jobs`].
//!
//! It fails closed. Every file's output is computed before any is written, and a
//! file that cannot be handled fails the run with an [`Error`] that names it,
//! leaving the walked tree as it was. In `--check` mode ([`Options::check`])
//! nothing is written at all; the report says what would happen.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use globset::{Glob, GlobSet, GlobSetBuilder};
use rayon::prelude::*;
use rayon::ThreadPoolBuilder;

use crate::canary::CanaryScanner;
use crate::edit::Edit;
use crate::edit::EditSet;
use crate::error::{Error, Result};
use crate::options::{Options, VendorInput};
use crate::pass::literals::LiteralsPass;
use crate::pass::markup::collect_markup_edits;
use crate::pass::names::collect_proxy_edits;
use crate::pass::{FileContext, Pass};
use crate::proxy::ProxyEngine;
use crate::report::{Fallback, FileReport, FileStatus, Protection, Report};
use crate::vendor::{self, VendorFile};
use crate::walk::{eligibility, is_source_map, walk_files, Eligibility, FileKind, SkipReason};

/// The obfuscator. Build it with [`Obfuscator::new`] from a set of options, then
/// call [`Obfuscator::obfuscate_dir`] on each built directory.
pub struct Obfuscator {
    options: Options,
    proxy: ProxyEngine,
    canaries: CanaryScanner,
    module_matcher: GlobSet,
    no_vm_matcher: GlobSet,
}

impl Obfuscator {
    /// Build an obfuscator from run options.
    ///
    /// This does not touch the filesystem. It compiles the proxy renaming engine
    /// from the options, drawing the per-build rename key once, so every file in
    /// the run renames a proxy name to the same substitute. It returns `Err` if
    /// the proxy config does not compile (a bad names regex or vendor glob).
    pub fn new(options: Options) -> Result<Self> {
        let proxy = ProxyEngine::new(&options.proxy, &options.canaries, options.seed.as_deref())?;
        let mut modules = GlobSetBuilder::new();
        for pattern in &options.module_globs {
            let glob = Glob::new(pattern).map_err(|error| Error::Config {
                path: PathBuf::from("--module-glob"),
                message: format!("invalid ES-module glob {pattern:?}: {error}"),
            })?;
            modules.add(glob);
        }
        let module_matcher = modules.build().map_err(|error| Error::Config {
            path: PathBuf::from("--module-glob"),
            message: error.to_string(),
        })?;
        let mut no_vm = GlobSetBuilder::new();
        for pattern in &options.no_vm_globs {
            let glob = Glob::new(pattern).map_err(|error| Error::Config {
                path: PathBuf::from("--no-vm-glob"),
                message: format!("invalid no-VM glob {pattern:?}: {error}"),
            })?;
            no_vm.add(glob);
        }
        let no_vm_matcher = no_vm.build().map_err(|error| Error::Config {
            path: PathBuf::from("--no-vm-glob"),
            message: error.to_string(),
        })?;
        let canaries = CanaryScanner::new(&options.canaries, options.canary_ignore_case);
        validate_header_options_with(&options, &canaries)?;
        Ok(Obfuscator {
            options,
            proxy,
            canaries,
            module_matcher,
            no_vm_matcher,
        })
    }

    /// The options this obfuscator runs with.
    pub fn options(&self) -> &Options {
        &self.options
    }

    /// Obfuscate every eligible file under `dir`, in place.
    ///
    /// Returns a [`Report`] of every file seen. In `--check` mode no file is
    /// written. Every file's output is computed and canary checked before any
    /// is written, so a file that cannot be handled fails the run with the
    /// tree untouched.
    pub fn obfuscate_dir(&self, dir: &Path) -> Result<Report> {
        if let Some(out_dir) = &self.options.out_dir {
            if !self.options.check {
                let stamp =
                    vendor::mint_stamp(self.options.seed.as_deref(), &self.canary_values())?;
                let built_at = crate::site::now_unix_secs();
                let (release_dir, build_id) =
                    crate::site::create_release_dir(out_dir, &stamp, built_at)?;
                let outcome = (|| -> Result<Report> {
                    crate::site::copy_dir_recursive(dir, &release_dir)?;
                    self.obfuscate_dir_in_place(&release_dir)
                })();
                return match outcome {
                    Ok(report) => {
                        if let Err(err) = crate::site::flip_current_symlink(out_dir, &build_id) {
                            let _ = fs::remove_dir_all(&release_dir);
                            return Err(err);
                        }
                        let _ = crate::site::gc_old_releases(
                            out_dir,
                            &build_id,
                            crate::site::KEEP_RELEASES,
                        );
                        Ok(report)
                    }
                    Err(err) => {
                        let _ = fs::remove_dir_all(&release_dir);
                        Err(err)
                    }
                };
            }
        }
        self.obfuscate_dir_in_place(dir)
    }

    fn obfuscate_dir_in_place(&self, dir: &Path) -> Result<Report> {
        self.validate_private_map_dir(dir)?;
        let files = self.files_without_injector_output(dir);
        let shared = self.shared_runtime_target();
        let mut report = Report::new(vec![dir.to_path_buf()]);
        for fr in self.process_files(&files, &HashSet::new(), dir, shared.as_deref())? {
            report.push(fr);
        }
        self.write_shared_runtime(dir, shared.as_deref())?;
        self.prune_served_maps(dir)?;
        crate::injector::inject_into_dist(dir, &self.options.injector, self.options.check)?;
        if self.options.precompress && !self.options.check {
            crate::site::precompress_dir(dir, self.options.jobs, None)?;
        }
        Ok(report)
    }

    /// The shared runtime file name when `shared_runtime` is on and the VM runs,
    /// else `None`. The eligible chunks import it and [`write_shared_runtime`]
    /// writes it after the walk.
    fn shared_runtime_target(&self) -> Option<String> {
        (self.options.vm && self.options.shared_runtime).then(crate::vm::shared_runtime_filename)
    }

    /// Generated overlay assets are copied after the obfuscation pass. Do not
    /// reprocess an earlier run's copies when a build is invoked twice.
    fn files_without_injector_output(&self, dir: &Path) -> Vec<PathBuf> {
        let generated = dir.join(crate::injector::names(&self.options.injector).dir);
        walk_files(dir)
            .into_iter()
            .filter(|file| !self.options.injector.enabled || !file.starts_with(&generated))
            .collect()
    }

    /// Check the map output path before any file is changed. The private map
    /// directory need not exist yet, so canonicalize its closest existing
    /// parent and append the remaining path inside the served root check.
    fn validate_private_map_dir(&self, dir: &Path) -> Result<()> {
        let root = fs::canonicalize(dir).map_err(|e| Error::io(dir, e))?;
        let Some(private) = &self.options.sourcemap_dir else {
            return Ok(());
        };
        let absolute = if private.is_absolute() {
            private.clone()
        } else {
            std::env::current_dir()
                .map_err(|e| Error::io(private, e))?
                .join(private)
        };
        let ancestor = absolute
            .ancestors()
            .find(|path| path.exists())
            .ok_or_else(|| Error::Config {
                path: private.clone(),
                message: "private map path has no existing ancestor".into(),
            })?;
        let resolved = fs::canonicalize(ancestor)
            .map_err(|e| Error::io(ancestor, e))?
            .join(
                absolute
                    .strip_prefix(ancestor)
                    .map_err(|_| Error::Engine("map prefix"))?,
            );
        if resolved.starts_with(&root) {
            return Err(Error::Config {
                path: private.clone(),
                message: "private source maps must be outside the served build".into(),
            });
        }
        Ok(())
    }

    /// Source maps disclose the input source even when the script's
    /// `sourceMappingURL` was removed. A build can contain maps with no link,
    /// so delete every served `.map`, even those no comment names.
    /// The private debugging map directory must stay outside the served tree.
    fn prune_served_maps(&self, dir: &Path) -> Result<()> {
        self.validate_private_map_dir(dir)?;
        for map in walk_files(dir)
            .into_iter()
            .filter(|path| is_source_map(path))
        {
            if self.options.check {
                return Err(Error::Config {
                    path: map,
                    message: "source map remains in served output; run estrogen without --check to remove it".into(),
                });
            }
            // A linked map may already have been deleted while its script was
            // rewritten. Do not swallow unrelated filesystem errors.
            match fs::remove_file(&map) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(Error::io(map, err)),
            }
        }
        Ok(())
    }

    /// Write the shared runtime module at `root`, after the walk so it is never
    /// itself obfuscated. Check mode writes nothing.
    fn write_shared_runtime(&self, root: &Path, shared: Option<&str>) -> Result<()> {
        if self.options.check {
            return Ok(());
        }
        if let Some(filename) = shared {
            let dest = root.join(filename);
            let module = crate::vm::shared_runtime_module();
            let bytes = self.out_bytes(&dest, "", &module)?;
            fs::write(&dest, bytes).map_err(|e| Error::io(&dest, e))?;
        }
        Ok(())
    }

    /// Obfuscate each file in `files` in parallel, skipping any path in
    /// `exclude`, and collect the per-file reports.
    ///
    /// Every file is planned before any is written: the passes, the VM, the
    /// rename and the canary scan run over the whole set first, and the files
    /// are written only when all of them succeeded. A failure leaves the tree
    /// exactly as it was, and names every file that failed. In `--check` mode nothing is written either way.
    fn process_files(
        &self,
        files: &[PathBuf],
        exclude: &HashSet<PathBuf>,
        root: &Path,
        shared: Option<&str>,
    ) -> Result<Vec<FileReport>> {
        let pool = ThreadPoolBuilder::new()
            .num_threads(self.options.jobs.max(1))
            .build()
            .map_err(|e| Error::Config {
                path: PathBuf::from("<pool>"),
                message: format!("could not start the worker pool: {e}"),
            })?;

        let results: Vec<Result<Planned>> = pool.install(|| {
            files
                .par_iter()
                .filter(|p| !exclude.contains(*p))
                .map(|p| {
                    let planned = self.plan_file(p, root, shared, None)?;
                    self.scan_skipped(&planned.report)?;
                    Ok(planned)
                })
                .collect()
        });
        // Every file is planned before any is written. A failure in one file
        // does not hide one in another, so the run lists each, and writes
        // nothing when any failed.
        let mut planned = Vec::with_capacity(results.len());
        let mut errors = Vec::new();
        for result in results {
            match result {
                Ok(p) => planned.push(p),
                // One file's several canary hits join the run's list flat.
                Err(Error::Canaries(hits)) => errors.extend(hits),
                Err(e) => errors.push(e),
            }
        }
        if errors.len() == 1 {
            return Err(errors.remove(0));
        }
        if errors.len() > 1 && errors.iter().all(Error::is_canary) {
            return Err(Error::Canaries(errors));
        }
        if !errors.is_empty() {
            return Err(Error::Many(errors));
        }
        if !self.options.check {
            for p in &planned {
                p.commit()?;
            }
        }
        Ok(planned.into_iter().map(|p| p.report).collect())
    }

    /// Vendor the configured `[[vendor]]` inputs into `dist`, then obfuscate the
    /// rest of the tree. This is the build-glue entry point: it copies packages
    /// and folders into the served tree under stamped neutral names, rewrites
    /// their references, strips source maps, obfuscates the ones that ask for it
    /// and the app chunks, and keeps the vendored transports verbatim but canary
    /// checked. [`obfuscate_dir`](Self::obfuscate_dir) stays obfuscate-only.
    ///
    /// The per-build stamp is minted once and reused across every input, so a
    /// reference rewritten to a stamped name matches the file that lands there.
    pub fn build(&self, dist: &Path) -> Result<Report> {
        let stamp = vendor::mint_stamp(self.options.seed.as_deref(), &self.canary_values())?;
        let built_at = crate::site::now_unix_secs();
        if let Some(out_dir) = &self.options.out_dir {
            if !self.options.check {
                let (release_dir, build_id) =
                    crate::site::create_release_dir(out_dir, &stamp, built_at)?;
                let outcome =
                    (|| -> Result<(Report, Option<(PathBuf, crate::site::BuildManifest)>)> {
                        crate::site::copy_dir_recursive(dist, &release_dir)?;
                        self.build_in_place(
                            &release_dir,
                            &release_dir,
                            &stamp,
                            built_at,
                            &build_id,
                            Some(out_dir),
                        )
                    })();
                return match outcome {
                    Ok((report, deferred_manifest)) => {
                        if let Err(err) = crate::site::flip_current_symlink(out_dir, &build_id) {
                            let _ = fs::remove_dir_all(&release_dir);
                            return Err(err);
                        }
                        let _ = crate::site::gc_old_releases(
                            out_dir,
                            &build_id,
                            crate::site::KEEP_RELEASES,
                        );
                        // Write manifest LAST as the single atomic commit barrier
                        // for holyWisp's file watcher.
                        if let Some((target, built)) = deferred_manifest {
                            built.write_atomic(&target)?;
                        }
                        Ok(report)
                    }
                    Err(err) => {
                        let _ = fs::remove_dir_all(&release_dir);
                        Err(err)
                    }
                };
            }
        }
        let build_id = format!("{stamp}-{built_at}");
        let (report, _) = self.build_in_place(dist, dist, &stamp, built_at, &build_id, None)?;
        Ok(report)
    }

    fn build_in_place(
        &self,
        dist: &Path,
        display_root: &Path,
        stamp: &str,
        built_at: u64,
        build_id: &str,
        staged_out_dir: Option<&Path>,
    ) -> Result<(Report, Option<(PathBuf, crate::site::BuildManifest)>)> {
        self.validate_private_map_dir(dist)?;
        let mut report = Report::new(vec![display_root.to_path_buf()]);
        let mut vendor_manifest = vendor::VendorManifest::new(stamp);

        let mut vendored: HashSet<PathBuf> = HashSet::new();
        for input in &self.options.vendor {
            // Sum each rewrite's matches across all the input's files, so a
            // `required` or `count` assertion is about the input as a whole: the
            // reference usually lives in one file (a loader) while others carry
            // none.
            let mut totals = vec![0usize; input.rewrite.len()];
            for vf in vendor::resolve(input, dist, stamp)? {
                let (fr, counts) = self.vendor_one(&vf, input, stamp, dist)?;
                for (total, c) in totals.iter_mut().zip(counts) {
                    *total += c;
                }
                vendor_manifest.add(dist, &vf);
                vendored.insert(vf.dest);
                report.push(fr);
            }
            vendor::check_rewrites(input, &totals)?;
        }

        // Obfuscate everything else under dist (the app chunks and shells),
        // leaving the vendored files exactly as they were brought in.
        let shared = self.shared_runtime_target();
        for fr in self.process_files(
            &self.files_without_injector_output(dist),
            &vendored,
            dist,
            shared.as_deref(),
        )? {
            report.push(fr);
        }
        self.write_shared_runtime(dist, shared.as_deref())?;
        self.prune_served_maps(dist)?;
        crate::injector::inject_into_dist(dist, &self.options.injector, self.options.check)?;

        // Determine if the manifest lands inside `dist` so precompression and
        // asset hashing exclude the manifest file itself.
        let manifest_rel = self.options.manifest.as_ref().and_then(|p| {
            if staged_out_dir.is_some() {
                None
            } else if p.is_relative() {
                Some(p.to_string_lossy().replace('\\', "/"))
            } else {
                p.strip_prefix(dist)
                    .ok()
                    .map(|r| r.to_string_lossy().replace('\\', "/"))
            }
        });

        if self.options.precompress && !self.options.check {
            crate::site::precompress_dir(dist, self.options.jobs, manifest_rel.as_deref())?;
        }

        // Assemble the unified build manifest last, after all passes and
        // precompression, so it records final hashes, ETags, and sidecar sizes.
        let mut deferred = None;
        if !self.options.check {
            if let Some(path) = &self.options.manifest {
                let injector_dir = self.options.injector.enabled.then(|| {
                    crate::injector::names(&self.options.injector)
                        .dir
                        .to_string_lossy()
                        .replace('\\', "/")
                });
                let built = crate::site::BuildManifest::inspect(crate::site::InspectParams {
                    dist,
                    display_root,
                    stamp,
                    built_at,
                    build_id,
                    vendor_files: vendor_manifest.files,
                    site_cfg: &self.options.site,
                    exclude_rel: manifest_rel.as_deref(),
                    injector_dir: injector_dir.as_deref(),
                })?;
                if let Some(out_dir) = staged_out_dir {
                    let target = if path.is_absolute() {
                        path.clone()
                    } else {
                        out_dir.join(path)
                    };
                    deferred = Some((target, built));
                } else {
                    let target = if path.is_absolute() {
                        path.clone()
                    } else {
                        dist.join(path)
                    };
                    built.write_atomic(&target)?;
                }
            }
        }
        Ok((report, deferred))
    }

    /// Bring one vendored file in: copy it to its destination, apply the input's
    /// text rewrites and strip a source-map comment, then obfuscate it when the
    /// input asks or keep it verbatim. A binary file is copied byte for byte. In
    /// every case the result is canary checked and the build fails closed on a
    /// surviving canary.
    fn vendor_one(
        &self,
        vf: &VendorFile,
        input: &VendorInput,
        stamp: &str,
        dist: &Path,
    ) -> Result<(FileReport, Vec<usize>)> {
        if let Some(parent) = vf.dest.parent() {
            fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
        }
        let kind = FileKind::classify(&vf.dest);

        // A wasm module is routed by extension, never by whether its bytes decode
        // as UTF-8: a blind text replace over a `.wasm` corrupts its LEB128
        // lengths. Rewrites, if any, edit only the name and data byte ranges.
        if kind == FileKind::Wasm {
            return self.vendor_wasm(vf, input, stamp, kind);
        }

        match fs::read_to_string(&vf.src) {
            Ok(text) => {
                let (rewritten, counts) = vendor::apply_rewrites(&text, &input.rewrite, stamp);
                let mut set = EditSet::new();
                if let Some(edit) = sourcemap_strip_edit(&rewritten) {
                    set.push(edit);
                }
                let text = set.apply(&rewritten)?;
                if !self.options.check {
                    fs::write(&vf.dest, &text).map_err(|e| Error::io(&vf.dest, e))?;
                }
                let fr = match input.mode {
                    crate::options::VendorMode::Obfuscate if !self.options.check => {
                        // Rooted at the dist, so `no_vm_globs` and the proxy
                        // globs read the same dist-relative path the walk does.
                        // The script kind is the file's own: a package script
                        // copied into `_astro/` is not a module because
                        // `module_globs` says `_astro/*.js`.
                        let inner =
                            self.obfuscate_file_in(&vf.dest, dist, None, Some(input.module))?;
                        let mut fr = FileReport::vendored(&vf.dest, kind, inner.is_protected());
                        fr.protection = inner.protection;
                        fr.stringified = inner.stringified;
                        fr.plain_names = inner.plain_names;
                        fr
                    }
                    crate::options::VendorMode::Obfuscate => {
                        FileReport::vendored(&vf.dest, kind, false)
                    }
                    crate::options::VendorMode::Verbatim => {
                        self.scan_canaries(&vf.dest, text.as_bytes())?;
                        FileReport::vendored(&vf.dest, kind, false)
                    }
                };
                Ok((fr, counts))
            }
            Err(_) => {
                // A non-wasm binary (an image, a font): copy the bytes unchanged.
                // Text rewrites do not apply, so it contributes no matches; it is
                // still canary checked.
                let bytes = fs::read(&vf.src).map_err(|e| Error::io(&vf.src, e))?;
                if !self.options.check {
                    fs::write(&vf.dest, &bytes).map_err(|e| Error::io(&vf.dest, e))?;
                }
                self.scan_canaries(&vf.dest, &bytes)?;
                Ok((
                    FileReport::vendored(&vf.dest, kind, false),
                    vec![0; input.rewrite.len()],
                ))
            }
        }
    }

    /// Bring one vendored wasm module in. With rewrites it edits only the name
    /// and data byte ranges at equal length and re-validates
    /// ([`vendor::apply_wasm_rewrites`]); with none it copies the bytes. In every
    /// case it is canary checked and returns the per-rewrite match counts.
    fn vendor_wasm(
        &self,
        vf: &VendorFile,
        input: &VendorInput,
        stamp: &str,
        kind: FileKind,
    ) -> Result<(FileReport, Vec<usize>)> {
        let bytes = fs::read(&vf.src).map_err(|e| Error::io(&vf.src, e))?;
        let (out, counts) = if input.rewrite.is_empty() {
            (bytes, Vec::new())
        } else {
            vendor::apply_wasm_rewrites(&bytes, &input.rewrite, stamp, &vf.dest)?
        };
        if !self.options.check {
            fs::write(&vf.dest, &out).map_err(|e| Error::io(&vf.dest, e))?;
        }
        self.scan_canaries(&vf.dest, &out)?;
        Ok((FileReport::vendored(&vf.dest, kind, false), counts))
    }

    /// Whether this run writes comment headers. An empty marker is the legacy
    /// spelling of `header = false`.
    fn writes_header(&self) -> bool {
        self.options.header
            && !self
                .options
                .marker
                .as_deref()
                .is_some_and(|marker| marker.trim().is_empty())
    }

    /// The text with the configured header policy applied. No-header output
    /// drops the exact generated comments and inserts nothing in their place.
    fn marked<'a>(&self, text: &'a str) -> std::borrow::Cow<'a, str> {
        crate::watermark::apply_header(text, self.options.marker.as_deref(), self.options.header)
    }

    /// The bytes to write for a processed file: its BOM kept and the header
    /// policy applied. A no-header output is scanned after removing comments,
    /// whose removal can join text across the old comment boundary.
    fn out_bytes(&self, path: &Path, original: &str, rewritten: &str) -> Result<Vec<u8>> {
        let bytes = with_bom(original, &self.marked(rewritten));
        if !self.writes_header() {
            self.scan_canaries(path, &bytes)?;
        }
        Ok(bytes)
    }

    /// Fail closed if any canary appears in `bytes`, in any form the scanner
    /// matches (see [`crate::canary`]).
    fn scan_canaries(&self, path: &Path, bytes: &[u8]) -> Result<()> {
        let hits = self
            .canaries
            .scan(bytes)
            .map_err(|message| Error::CanaryScan {
                path: path.to_path_buf(),
                message,
            })?;
        // Every hit, not the first: a gate fixing leaks should see them all
        // from one run.
        let mut errors: Vec<Error> = hits
            .into_iter()
            .map(|hit| {
                if hit.form == crate::canary::Form::Plain && !hit.gzip {
                    Error::Canary {
                        path: path.to_path_buf(),
                        literal: hit.value,
                    }
                } else {
                    Error::CanaryEncoded {
                        path: path.to_path_buf(),
                        form: hit.describe(),
                        literal: hit.value,
                    }
                }
            })
            .collect();
        match errors.len() {
            0 => Ok(()),
            1 => Err(errors.remove(0)),
            _ => Err(Error::Canaries(errors)),
        }
    }

    /// Scan a file estrogen did not rewrite (a skipped type, an already
    /// obfuscated chunk, a binary) for canaries. It still ships, so it fails
    /// closed like any other. A served `.map` is left to `prune_served_maps`.
    fn scan_skipped(&self, report: &FileReport) -> Result<()> {
        if self.canaries.is_empty()
            || !matches!(report.status, crate::report::FileStatus::Skipped(_))
            || matches!(
                report.status,
                crate::report::FileStatus::Skipped(SkipReason::SourceMap)
            )
        {
            return Ok(());
        }
        let bytes = fs::read(&report.path).map_err(|e| Error::io(&report.path, e))?;
        self.scan_canaries(&report.path, &bytes)
    }

    /// The canary values, for the stamp mint.
    fn canary_values(&self) -> Vec<String> {
        self.options
            .canaries
            .iter()
            .map(|c| c.value.clone())
            .collect()
    }

    /// Obfuscate one file in place and report what happened to it.
    ///
    /// A skipped file (a `.map`, an unhandled type, or one already obfuscated) is
    /// read only enough to decide, and reported as a skip. An eligible file is
    /// parsed and run through its passes; the edits are spliced into the source
    /// and, unless `--check` is set or there were no edits, written back. A file
    /// that cannot be parsed or handled returns an [`Error`] and is not written.
    ///
    /// The source map, when `--sourcemap` is set, is written under that dir at
    /// the file's path relative to its own directory. [`obfuscate_dir`](Self::obfuscate_dir)
    /// roots the relative path at the processed directory instead.
    pub fn obfuscate_file(&self, path: &Path) -> Result<FileReport> {
        let root = path.parent().unwrap_or_else(|| Path::new("."));
        // A single file is one chunk, so there is nothing to share a runtime with.
        self.obfuscate_file_in(path, root, None, None)
    }

    /// Plan one file and write it at once. The directory walk plans every file
    /// first instead ([`Self::plan_file`]) and writes only when all of them
    /// pass; this is for a single file and for a vendored input.
    fn obfuscate_file_in(
        &self,
        path: &Path,
        root: &Path,
        shared: Option<&str>,
        module: Option<bool>,
    ) -> Result<FileReport> {
        let planned = self.plan_file(path, root, shared, module)?;
        if !self.options.check {
            planned.commit()?;
        }
        Ok(planned.report)
    }

    /// Work out what one file becomes, without writing anything, rooting the
    /// emitted source map's relative path at `root`.
    ///
    /// `module` overrides `module_globs` for the chunk's script kind: `Some(true)`
    /// compiles it as an ES module, `Some(false)` decides from its own syntax,
    /// and `None` asks `module_globs`. A vendored file passes its input's
    /// `module` setting, and so never matches the `[proxy]` vendor globs.
    ///
    /// An error names the file.
    fn plan_file(
        &self,
        path: &Path,
        root: &Path,
        shared: Option<&str>,
        module: Option<bool>,
    ) -> Result<Planned> {
        let mut planned = self
            .plan_file_unnamed(path, root, shared, module)
            .map_err(|e| name_the_file(path, e))?;
        self.rewrite_legacy_header(path, &mut planned)?;
        Ok(planned)
    }

    /// A file skipped as already obfuscated, or a page whose only script
    /// carries the header, may carry another tool's `__FRX_OBF__` header
    /// (Fracital's `obfuscate-build.mjs` runs before estrogen there). It
    /// stays skipped, but its header becomes the site's, so the legacy name
    /// does not ship. A second run still recognizes the site's header.
    fn rewrite_legacy_header(&self, path: &Path, planned: &mut Planned) -> Result<()> {
        if planned.write.is_some()
            || !matches!(
                planned.report.status,
                FileStatus::Skipped(SkipReason::AlreadyProcessed | SkipReason::NothingToHide)
            )
        {
            return Ok(());
        }
        let kind = FileKind::classify(path);
        if !matches!(kind, FileKind::Js | FileKind::Html | FileKind::Svg) {
            return Ok(());
        }
        let source = fs::read_to_string(path).map_err(|e| Error::io(path, e))?;
        if let Some(rewritten) = crate::watermark::rewrite_legacy_headers(&source, kind) {
            let bytes = self.out_bytes(path, &source, &rewritten)?;
            self.scan_canaries(path, &bytes)?;
            planned.write = Some((path.to_path_buf(), bytes));
        }
        Ok(())
    }

    fn plan_file_unnamed(
        &self,
        path: &Path,
        root: &Path,
        shared: Option<&str>,
        module: Option<bool>,
    ) -> Result<Planned> {
        let relative = path.strip_prefix(root).unwrap_or(path);
        // In the build scope a file's own name is never renamed, so a name in
        // it would no longer match a renamed reference to it.
        if self.proxy.build_scope() {
            self.check_file_name(relative)?;
        }

        // CSS is not an obfuscation target, so it never reaches the eligibility
        // gate; it is minified here as a size-only asset step when enabled. The
        // asset steps are compiled out for wasm32 (see [`Self::css_intercept`]).
        if let Some(result) = self.css_intercept(path) {
            return result;
        }

        // A wasm module the rename covers gets its names and data mapped at the
        // same length (the spec's `processProxyWasmFile`).
        if FileKind::classify(path) == FileKind::Wasm {
            return self.plan_wasm(path, relative);
        }

        // Decide on the path alone first, so a `.map` or an unhandled type is
        // never even read.
        if let Eligibility::Skip(reason) = eligibility(path, None) {
            if reason == SkipReason::Policy
                && self.proxy.build_scope()
                && !self.proxy.keeps_file(relative)
            {
                self.check_unreached_text(path)?;
            }
            return Ok(Planned::report(FileReport::skipped(
                path,
                FileKind::classify(path),
                reason,
            )));
        }

        let source = fs::read_to_string(path).map_err(|e| Error::io(path, e))?;

        let kind = match eligibility(path, Some(&source)) {
            Eligibility::Process(kind) => kind,
            Eligibility::Skip(reason) => {
                let kind = FileKind::classify(path);
                // `--require-vm` reads what the earlier run left in a skipped
                // script: a VM chunk passes it, a literal pool does not. The
                // check parses the file, so only that gate pays for it.
                let earlier_vm = self.options.require_vm
                    && kind == FileKind::Js
                    && reason == SkipReason::AlreadyProcessed
                    && crate::watermark::vm_output(&source);
                return Ok(Planned::report(
                    FileReport::skipped(path, kind, reason).with_earlier_vm(earlier_vm),
                ));
            }
        };

        // Asset minification runs first, before the cloak pass, and produces a
        // smaller base for the pass to edit. A plain image SVG is shrunk with the
        // SVGO default job set; an HTML shell is minified. Both fail closed, and
        // both are compiled out for wasm32. See [`Self::optimize_markup`].
        let optimized: Option<String> = self.optimize_markup(kind, &source);

        // One transform per file: a proxy vendor JS file is renamed, any other
        // JS chunk goes to the VM (or full literal encryption), and HTML/SVG run
        // the markup pass. This mirrors the reference's `isProxyVendor ? proxy :
        // app` split. The proxy globs match the dist-relative path, so a
        // checkout under a `vendor` folder does not send every file down the
        // proxy path. A vendored file (`module` is Some) never takes it: its
        // `[[vendor]]` table already says how it is handled.
        let proxy_path = kind == FileKind::Js && module.is_none() && self.proxy.is_vendor(relative);
        // In the build scope a JS file that does not take the proxy path is
        // renamed by the same map before the VM or the literal pass sees it, so
        // its globals, exports, imports and strings agree with every other file.
        let renamed: Option<String> =
            if kind == FileKind::Js && self.proxy.build_scope() && !proxy_path {
                crate::pass::names::rename_js(path, &source, &self.proxy)?
            } else {
                None
            };
        // The text every pass works against: the renamed JS, the minified SVG or
        // HTML, or else the original source.
        let base: &str = renamed
            .as_deref()
            .or(optimized.as_deref())
            .unwrap_or(&source);
        let ctx = FileContext::new(path, kind, base, &self.options);
        // A VM chunk is a whole-file replacement, not a set of in-place edits, so
        // the sourceMappingURL strip and the private source map do not apply to
        // it (the replacement carries neither). Track that here.
        let mut vm_replaced = false;
        // The functions a VM chunk turns into strings, for the CLI warning.
        let mut stringified = Vec::new();
        let mut plain_names = Vec::new();
        // How the file is protected if a pass changes it, for the report.
        let mut protection = Protection::Markup;
        let mut edits = match kind {
            FileKind::Js => {
                // A file the globs select that carries no proxy name has nothing
                // for the proxy pass to rename, so it takes the app path instead
                // of shipping unchanged (a site's own `sw.js` under the default
                // `**/sw.js`).
                let proxy_edits = if proxy_path {
                    Some(collect_proxy_edits(&ctx, &self.proxy)?)
                } else {
                    None
                };
                if let Some(edits) = proxy_edits.filter(|edits| !edits.is_empty()) {
                    protection = Protection::Proxy;
                    edits
                } else if self.no_vm_matcher.is_match(relative) {
                    protection = Protection::Literals(Fallback::NoVmGlob);
                    LiteralsPass.collect_edits(&ctx)?
                } else {
                    match self.try_vm(
                        base,
                        shared
                            .and_then(|f| shared_runtime_specifier(path, root, f))
                            .as_deref(),
                        module.unwrap_or_else(|| self.module_matcher.is_match(relative)),
                    )? {
                        Some(crate::vm::VmOutcome::Compiled {
                            code,
                            stringified: found,
                            shape,
                            plain_names: names,
                        }) => {
                            plain_names = names;
                            vm_replaced = true;
                            stringified = found;
                            protection = Protection::Vm(shape);
                            let mut set = EditSet::new();
                            set.push(Edit::replace(0, base.len(), code));
                            set
                        }
                        outcome => {
                            protection = Protection::Literals(match outcome {
                                Some(crate::vm::VmOutcome::Declined(reason)) => {
                                    Fallback::Declined(reason)
                                }
                                _ => Fallback::VmOff,
                            });
                            LiteralsPass.collect_edits(&ctx)?
                        }
                    }
                }
            }
            FileKind::Html | FileKind::Svg => collect_markup_edits(&ctx, &self.proxy)?,
            FileKind::Wasm | FileKind::Other => EditSet::new(),
        };

        // Strip any bundler sourceMappingURL comment from a processed JS chunk.
        // Its map points at the pre-obfuscation source and must never ship. A VM
        // chunk is replaced wholesale, so there is nothing to strip (and a strip
        // edit would overlap the whole-file replacement).
        //
        // The `.map` it named holds the original source, so it is deleted from the
        // dist too once the chunk is written (see `local_map_to_delete`). A VM
        // chunk drops the comment with the rest of the original text, so its map
        // is orphaned the same way and goes as well.
        let orphan_map = if kind == FileKind::Js {
            local_map_to_delete(&source, path, root)
        } else {
            None
        };
        if kind == FileKind::Js && !vm_replaced {
            if let Some(edit) = sourcemap_strip_edit(base) {
                // The comment is deleted, so drop any earlier edit inside it (a
                // proxy-name rename of a map filename such as scramjet.js.map),
                // which would otherwise overlap the strip and fail the apply.
                edits.drop_within(edit.start, edit.end);
                edits.push(edit);
            }
        }

        // The markup outside the scripts takes the rename when the file is
        // covered: every page and SVG in the build scope, the `vendor` globs in
        // the vendor scope (the spec's `mapProxyMarkup`). It runs on the markup
        // pass's output, as in the spec.
        let markup_rename =
            matches!(kind, FileKind::Html | FileKind::Svg) && self.proxy.renames(relative);
        let markup_renamed = if markup_rename {
            let applied = edits.apply(base)?;
            crate::pass::markup::rename_markup(&applied, kind == FileKind::Svg, &self.proxy)?
        } else {
            None
        };

        if edits.is_empty() && renamed.is_none() && markup_renamed.is_none() {
            // No pass rewrote the file. If SVG optimization shrank it, the
            // optimized bytes are still a change to write; otherwise the file is
            // left exactly as it was.
            if let Some(opt) = optimized {
                // Fail closed: no canary may survive in the optimized asset. The
                // non-empty-edits path below scans `rewritten`; this path has no
                // edits, so it scans the optimized text directly.
                self.scan_canaries(path, opt.as_bytes())?;
                return Ok(Planned::write(
                    FileReport::obfuscated(path, kind).with_protection(Protection::Minified),
                    path,
                    self.out_bytes(path, &source, &opt)?,
                ));
            }
            // Fail closed here too: a file no pass touched still ships, so no
            // canary may be in it.
            self.scan_canaries(path, source.as_bytes())?;
            // An HTML or SVG file with no script, text, proxy name or canary
            // has nothing to hide, like a plain icon. A JS chunk no pass changed
            // stays unchanged, which is what `--check` flags.
            if matches!(kind, FileKind::Html | FileKind::Svg) {
                return Ok(Planned::report(FileReport::skipped(
                    path,
                    kind,
                    SkipReason::NothingToHide,
                )));
            }
            return Ok(Planned::report(FileReport::unchanged(path, kind)));
        }

        let markup_was_renamed = markup_renamed.is_some();
        let rewritten = match markup_renamed {
            Some(text) => text,
            None => edits.apply(base)?,
        };
        // Scan and parse the text after the header policy. A no-header run must
        // not reject the generated comment that its final output removes.
        let rewritten = self.marked(&rewritten).into_owned();
        // Fail closed: a JS chunk that no longer parses is a pass bug, and estrogen
        // never writes a broken chunk over a working one.
        if kind == FileKind::Js {
            crate::pass::ensure_js_reparses(path, &rewritten)?;
        }
        // Fail closed: no canary literal may survive verbatim in the output. This
        // is the check-plaintext-leaks guarantee enforced at write time.
        self.scan_canaries(path, rewritten.as_bytes())?;
        // Final step: collapse the edited chunk to one line. The VM path already
        // ships one line; this handles the literal and proxy edit-and-splice
        // output. It fails closed, so `minified` is the reprinted single line
        // only when it still re-parses and carries no canary, else the
        // edit-preserving `rewritten` is kept. A minified chunk, like a VM chunk,
        // carries no edit-based source map: the reprint does not line up with the
        // source, so no private map is written for it.
        let minified = if self.options.minify && kind == FileKind::Js && !vm_replaced {
            self.minify_js_chunk(path, &rewritten)
        } else {
            None
        };
        let output = minified.as_deref().unwrap_or(&rewritten);

        let mut report = FileReport::obfuscated(path, kind).with_protection(protection);
        report.stringified = stringified;
        report.plain_names = plain_names;
        let mut planned = Planned::write(report, path, self.out_bytes(path, &source, output)?);
        // A missing file is fine: another chunk may have named the same map.
        planned.remove = orphan_map;
        // The private map traces edits against the source text. A VM chunk is
        // a whole-file replacement, an optimized SVG was reshaped before the
        // cloak pass edited it, a minified chunk was reprinted, and a renamed
        // file was edited against its renamed text, so in each the output does
        // not line up with the original source and no map is written.
        if !vm_replaced
            && optimized.is_none()
            && minified.is_none()
            && renamed.is_none()
            && !markup_was_renamed
        {
            planned.sourcemap = self.sourcemap_for(path, root, &source, &edits, output);
        }
        Ok(planned)
    }

    /// Plan a `.wasm` file: map its names and data when the rename covers it,
    /// else leave it as an unhandled type.
    fn plan_wasm(&self, path: &Path, relative: &Path) -> Result<Planned> {
        let skipped = || {
            Ok(Planned::report(FileReport::skipped(
                path,
                FileKind::Wasm,
                SkipReason::Policy,
            )))
        };
        if !self.proxy.renames(relative) {
            return skipped();
        }
        let bytes = fs::read(path).map_err(|e| Error::io(path, e))?;
        if !bytes.starts_with(b"\0asm") {
            return skipped();
        }
        let out = self.proxy.map_wasm(&bytes)?;
        if out == bytes {
            return skipped();
        }
        self.scan_canaries(path, &out)?;
        Ok(Planned::write(
            FileReport::obfuscated(path, FileKind::Wasm).with_protection(Protection::Proxy),
            path,
            out,
        ))
    }

    /// In the build scope, fail closed on a file whose path relative to the
    /// dist carries a proxy name: estrogen does not rename files, so a renamed
    /// reference to it would 404.
    fn check_file_name(&self, relative: &Path) -> Result<()> {
        let name = relative.to_string_lossy().replace('\\', "/");
        if self.proxy.map_proxy_text(&name)? != name {
            return Err(Error::Proxy {
                message: "its path carries a proxy name, and estrogen renames the references to a file but not the file; give it a neutral name, or list the text in [proxy] keep".to_string(),
            });
        }
        Ok(())
    }

    /// In the build scope, fail closed on a text file the rename cannot reach
    /// (a stylesheet, JSON, plain text) that carries a proxy name outside a
    /// `keep` span: the scripts that read it are renamed, so it would no
    /// longer match them. A binary file is not read as text.
    fn check_unreached_text(&self, path: &Path) -> Result<()> {
        if is_source_map(path) {
            return Ok(());
        }
        let bytes = fs::read(path).map_err(|e| Error::io(path, e))?;
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return Ok(());
        };
        self.check_unreached_str(text)
    }

    /// [`Self::check_unreached_text`] for text already read.
    fn check_unreached_str(&self, text: &str) -> Result<()> {
        if !self.proxy.has_proxy_name(text) || self.proxy.map_proxy_text(text)? == text {
            return Ok(());
        }
        let at = self
            .proxy
            .first_renamed(text)
            .map(|t| format!(" ({t:?})"))
            .unwrap_or_default();
        Err(Error::Proxy {
            message: format!(
                "carries a proxy name{at} in a file type the build-scope rename does not rewrite; move the text into a script or a page, list the text in [proxy] keep, or list the file in [proxy] keep_files if no renamed script reads a name from it"
            ),
        })
    }

    /// Minify an SVG or HTML asset before the cloak pass, or `None` to keep the
    /// original. SVG and HTML are the two asset kinds the cloak pass edits; the
    /// result becomes the base for that pass. A cloak SVG (inline `<script>`) and
    /// an already-marked document are left for the cloak pass. Both steps fail
    /// closed. The asset optimizers are not built for wasm32, where this is a
    /// no-op.
    #[cfg(not(target_arch = "wasm32"))]
    fn optimize_markup(&self, kind: FileKind, source: &str) -> Option<String> {
        match kind {
            FileKind::Svg
                if self.options.optimize_svg && !crate::pass::svg::is_cloak_or_marked(source) =>
            {
                crate::pass::svg::optimize_svg_asset(source)
            }
            FileKind::Html
                if self.options.minify_html && !crate::watermark::marked_markup(source, false) =>
            {
                crate::pass::html::minify_html_doc(source)
            }
            _ => None,
        }
    }

    /// On wasm32 the asset optimizers are not built, so markup minification is a
    /// no-op and the cloak pass edits the original source.
    #[cfg(target_arch = "wasm32")]
    fn optimize_markup(&self, _kind: FileKind, _source: &str) -> Option<String> {
        None
    }

    /// Minify a `.css` file and report it, or `None` when the path is not a
    /// stylesheet or CSS minification is off. CSS never reaches the eligibility
    /// gate, so it is intercepted here. The CSS minifier is not built for wasm32,
    /// where this is always `None`.
    #[cfg(not(target_arch = "wasm32"))]
    fn css_intercept(&self, path: &Path) -> Option<Result<Planned>> {
        if self.options.minify_css && is_css(path) {
            Some(self.minify_css_file(path))
        } else {
            None
        }
    }

    /// On wasm32 the CSS minifier is not built, so CSS is never intercepted.
    #[cfg(target_arch = "wasm32")]
    fn css_intercept(&self, _path: &Path) -> Option<Result<Planned>> {
        None
    }

    /// Minify one `.css` file in place and report what happened to it.
    ///
    /// CSS is a size-only asset step, not an obfuscation target. The stylesheet is
    /// minified with lightningcss; on a parse error the original is kept and the
    /// file is reported as a skip, the same as an unhandled type. When it parses,
    /// the result is scanned for canaries (so a sensitive literal is caught even
    /// in an already-minimal stylesheet) and written only when it is strictly
    /// smaller. In `--check` mode nothing is written.
    #[cfg(not(target_arch = "wasm32"))]
    fn minify_css_file(&self, path: &Path) -> Result<Planned> {
        let kind = FileKind::classify(path);
        let source = fs::read_to_string(path).map_err(|e| Error::io(path, e))?;
        // An empty stylesheet has nothing to minify and nothing to hide. It is
        // not an unsupported type, and not a miss for `--check` either.
        if source.trim().is_empty() {
            return Ok(Planned::report(FileReport::skipped(
                path,
                kind,
                SkipReason::NothingToHide,
            )));
        }
        // The text that ships: the optimized stylesheet when it parsed and
        // either shrank or underwent a configured structural transform (nesting
        // lowering, vendor prefixing, or dead-rule stripping), else the original.
        let optimized = crate::pass::css::optimize_css_asset(&source, &self.options.css);
        let structural = crate::pass::css::has_structural_transforms(&self.options.css);
        let css_changed = optimized.as_ref().is_some_and(|m| {
            if structural {
                m != &source
            } else {
                m.len() < source.len()
            }
        });
        let base = if css_changed {
            optimized.as_deref().unwrap_or(&source)
        } else {
            &source
        };
        // The build-scope rename covers stylesheets the way it covers `<style>`
        // in a page (`map_markup`): every proxy name, a custom property or a
        // class a renamed script sets, takes the same same-length name. A
        // `url()` naming a proxy-named file is caught by that file's own path
        // check, since estrogen does not rename files.
        let renamed = if self.proxy.build_scope() {
            let mapped = self.proxy.map_proxy_text(base)?;
            (mapped != base).then_some(mapped)
        } else {
            None
        };
        let shipped = renamed.as_deref().unwrap_or(base);
        // Fail closed: no canary may survive in what ships.
        self.scan_canaries(path, shipped.as_bytes())?;
        // Write it only when it changed: optimized or renamed. An already-optimal
        // stylesheet with nothing to rename is a deliberate no-op, not a miss.
        if css_changed || renamed.is_some() {
            let protection = if renamed.is_some() {
                Protection::Proxy
            } else {
                Protection::Minified
            };
            Ok(Planned::write(
                FileReport::obfuscated(path, kind).with_protection(protection),
                path,
                self.out_bytes(path, &source, shipped)?,
            ))
        } else {
            Ok(Planned::report(FileReport::skipped(
                path,
                kind,
                SkipReason::Policy,
            )))
        }
    }

    /// Try to compile an app chunk to the bytecode VM, the default transform for
    /// a non-vendor JS chunk. Returns the whole-chunk replacement on success, or
    /// `None` when the VM is off, or the decline reason when the chunk uses a
    /// construct outside the VM's subset, in which case the caller falls back to
    /// the literal-pool and name passes. With the replacement come the functions
    /// the chunk turns into strings and its shape. See [`crate::vm`].
    fn try_vm(
        &self,
        source: &str,
        shared: Option<&str>,
        known_module: bool,
    ) -> Result<Option<crate::vm::VmOutcome>> {
        if !self.options.vm {
            return Ok(None);
        }
        crate::vm::try_compile_chunk_reporting(source, &self.options, shared, known_module)
            .map(Some)
    }

    /// Reprint an edited JS chunk as a single line, or `None` to keep the
    /// edit-preserving output.
    ///
    /// This is the final step on the literal and proxy edit-and-splice path (the
    /// VM path is already one line). It fails closed: the reprinted line must
    /// re-parse, and no canary may surface in it, or the edited `rewritten` is
    /// kept instead. The `rewritten` the caller passes already re-parsed and
    /// passed the canary scan, so a fallback is always safe. See [`crate::minify`].
    fn minify_js_chunk(&self, path: &Path, rewritten: &str) -> Option<String> {
        let line = crate::minify::minify_js(path, rewritten)?;
        // Fail closed: the reprint must still be valid JS. A reprint that did not
        // round-trip is a bug, not a reason to ship a broken chunk.
        if crate::pass::ensure_js_reparses(path, &line).is_err() {
            return None;
        }
        // Fail closed: re-run the canary scan on the minified text. The reprint
        // cannot add a literal, but it can reshape one (a `\n` string becomes a
        // backtick template), so scan the final bytes rather than trust the
        // earlier scan of the edited form.
        if self.scan_canaries(path, line.as_bytes()).is_err() {
            return None;
        }
        Some(line)
    }

    /// The V3 source map for a processed file and where it goes, when
    /// `--sourcemap <dir>` is set. The map lands at `<dir>/<path relative to
    /// root>.map`, outside the served tree. The served chunk gets no map and no
    /// `sourceMappingURL`; this is the private debug map only. With no
    /// `sourcemap_dir` this is `None`.
    fn sourcemap_for(
        &self,
        path: &Path,
        root: &Path,
        source: &str,
        edits: &EditSet,
        output: &str,
    ) -> Option<(PathBuf, String)> {
        let dir = self.options.sourcemap_dir.as_ref()?;
        let rel = path
            .strip_prefix(root)
            .map(Path::to_path_buf)
            .unwrap_or_else(|_| PathBuf::from(path.file_name().unwrap_or(path.as_os_str())));
        let source_name = rel.to_string_lossy().replace('\\', "/");
        let edits = apply_header_to_edits(edits, &self.options);
        // Header replacement in untouched source text is outside the edit list.
        // Omit the map rather than ship positions for different output bytes.
        if edits.apply(source).ok()?.as_str() != output {
            return None;
        }
        let json = crate::sourcemap::build_v3(&source_name, source, &edits.sorted());
        let map_path = dir.join(format!("{}.map", rel.to_string_lossy()));
        Some((map_path, json))
    }

    /// Obfuscate several directories and merge their reports.
    pub fn obfuscate_dirs(&self, dirs: &[PathBuf]) -> Result<Report> {
        let mut combined = Report::new(dirs.to_vec());
        for dir in dirs {
            combined.absorb(self.obfuscate_dir(dir)?);
        }
        Ok(combined)
    }
}

/// Validate the header and marker options for an in-memory run.
pub(crate) fn validate_header_options(options: &Options) -> Result<()> {
    let canaries = CanaryScanner::new(&options.canaries, options.canary_ignore_case);
    validate_header_options_with(options, &canaries)
}

/// Validate marker syntax, header conflicts, and canaries in a custom marker.
fn validate_header_options_with(options: &Options, canaries: &CanaryScanner) -> Result<()> {
    if !options.header
        && options
            .marker
            .as_deref()
            .is_some_and(|marker| !marker.trim().is_empty())
    {
        return Err(Error::Config {
            path: PathBuf::from("--no-header"),
            message: "--no-header cannot be combined with a non-empty marker".into(),
        });
    }
    if let Some(marker) = &options.marker {
        crate::watermark::validate_marker(marker).map_err(|message| Error::Config {
            path: PathBuf::from("--marker"),
            message,
        })?;
        // Reject a marker that would reintroduce a canary before writing output.
        if let Some(hit) = canaries
            .scan(marker.as_bytes())
            .ok()
            .and_then(|h| h.into_iter().next())
        {
            return Err(Error::Config {
                path: PathBuf::from("--marker"),
                message: format!("the marker contains the canary {:?}", hit.value),
            });
        }
        crate::watermark::register_marker(marker);
    }
    Ok(())
}

/// Apply the header policy inside each replacement so source-map generated
/// columns describe the output after header removal or marker substitution.
pub(crate) fn apply_header_to_edits(edits: &EditSet, options: &Options) -> EditSet {
    let mut adjusted = EditSet::new();
    for edit in edits.edits() {
        let mut edit = edit.clone();
        edit.replacement = crate::watermark::apply_header(
            &edit.replacement,
            options.marker.as_deref(),
            options.header,
        )
        .into_owned();
        adjusted.push(edit);
    }
    adjusted
}

/// An edit that deletes a trailing bundler `sourceMappingURL` comment, or
/// `None` when the chunk has none. Both the `//#` and `//@` spellings are
/// handled, and one preceding newline is removed so no blank line is left. A
/// match that is not the last content in the file is left alone, matching the
/// reference's end-of-file anchor.
fn sourcemap_strip_edit(source: &str) -> Option<Edit> {
    let (del_start, _, line_end) = locate_sourcemap_comment(source)?;
    Some(Edit::replace(del_start, line_end, String::new()))
}

/// The module specifier a VM chunk at `path` uses to import the shared runtime
/// file `filename` at `root`: a relative path with one `../` per directory
/// between the chunk and the root, or `./<filename>` when the chunk sits at the
/// root. Returns `None` if `path` is not under `root` (it then inlines instead).
fn shared_runtime_specifier(path: &Path, root: &Path, filename: &str) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    // Directories between the root and the chunk: the relative path's components
    // minus the file name itself.
    let depth = rel.components().count().saturating_sub(1);
    let mut spec = String::new();
    if depth == 0 {
        spec.push_str("./");
    } else {
        for _ in 0..depth {
            spec.push_str("../");
        }
    }
    spec.push_str(filename);
    Some(spec)
}

/// Find a trailing `sourceMappingURL` comment. Returns the byte offset to start
/// deleting from (one preceding newline included), the offset of the comment
/// itself, and the offset of the end of its line. `None` when there is no such
/// comment or code follows it.
fn locate_sourcemap_comment(source: &str) -> Option<(usize, usize, usize)> {
    let start = ["//# sourceMappingURL=", "//@ sourceMappingURL="]
        .iter()
        .filter_map(|m| source.rfind(m))
        .max()?;
    let line_end = source[start..]
        .find('\n')
        .map(|n| start + n)
        .unwrap_or(source.len());
    if !source[line_end..].chars().all(char::is_whitespace) {
        return None;
    }
    let del_start = if source[..start].ends_with('\n') {
        start - 1
    } else {
        start
    };
    Some((del_start, start, line_end))
}

/// The local `.map` file a trailing `sourceMappingURL` comment names, when it
/// resolves to a path inside `root`. `js_path` is the chunk the comment was in;
/// a relative URL resolves against its directory.
///
/// Conservative on purpose: a remote or absolute URL, a `data:` URI, a rooted
/// path, a non-`.map` name, a path that climbs out of `root` (lexically or
/// through a symlink) and a target that is not a regular file all give `None`.
fn local_map_to_delete(source: &str, js_path: &Path, root: &Path) -> Option<PathBuf> {
    let (_, start, line_end) = locate_sourcemap_comment(source)?;
    let comment = &source[start..line_end];
    let url = comment[comment.find('=')? + 1..].trim();
    let url = url.split(['?', '#']).next().unwrap_or(url);
    if url.is_empty() || url.contains(':') || url.starts_with('/') || url.starts_with('\\') {
        return None;
    }
    let rel = percent_decode(url)?;
    let rel = Path::new(&rel);
    if rel.extension().and_then(|e| e.to_str()) != Some("map") {
        return None;
    }
    let mut target = js_path
        .parent()
        .unwrap_or_else(|| Path::new(""))
        .to_path_buf();
    for c in rel.components() {
        match c {
            std::path::Component::Normal(n) => target.push(n),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                target.pop();
            }
            _ => return None,
        }
    }
    // Resolve symlinks on both sides so a link inside the dist cannot lead out.
    let real_root = root.canonicalize().ok()?;
    let real_target = target.canonicalize().ok()?;
    if !real_target.starts_with(&real_root) || !real_target.is_file() {
        return None;
    }
    Some(target)
}

/// Decode `%XX` escapes in a URL path. `None` when the result is not UTF-8.
fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 3 <= b.len() {
            let hex = std::str::from_utf8(&b[i + 1..i + 3]).ok()?;
            if let Ok(v) = u8::from_str_radix(hex, 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).ok()
}

/// Write `rewritten` to `path`, keeping a UTF-8 byte-order mark if the original
/// had one. Input is UTF-8; a BOM at the head of the original is preserved.
/// Whether a path is a `.css` stylesheet, matched case-insensitively on the
/// extension. estrogen handles these as an asset minify step, not an obfuscation
/// target. Only the non-wasm32 CSS intercept calls this.
#[cfg(not(target_arch = "wasm32"))]
fn is_css(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("css"))
}

/// The bytes to write for `rewritten`, with the byte order mark put back when
/// `original` had one.
fn with_bom(original: &str, rewritten: &str) -> Vec<u8> {
    const BOM: &str = "\u{feff}";
    let mut body = Vec::with_capacity(BOM.len() + rewritten.len());
    if original.starts_with(BOM) && !rewritten.starts_with(BOM) {
        body.extend_from_slice(BOM.as_bytes());
    }
    body.extend_from_slice(rewritten.as_bytes());
    body
}

/// Prefix the file's path to an error that does not already carry it, so a
/// rename or wasm failure names the file it happened in.
fn name_the_file(path: &Path, error: Error) -> Error {
    match error {
        Error::Proxy { message } => Error::Proxy {
            message: format!("{}: {message}", path.display()),
        },
        Error::Wasm { message } => Error::Proxy {
            message: format!("{}: wasm: {message}", path.display()),
        },
        other => other,
    }
}

/// What one file's run decided, before anything is written. The directory walk
/// plans every file, and writes only when all of them succeeded, so a failure
/// in one file leaves the whole tree as it was.
struct Planned {
    /// What happened to the file, as the run reports it.
    report: FileReport,
    /// The file and its new bytes, when it changes.
    write: Option<(PathBuf, Vec<u8>)>,
    /// A served source map the rewritten chunk orphans, deleted with the write.
    remove: Option<PathBuf>,
    /// The private source map and where it goes (`--sourcemap`).
    sourcemap: Option<(PathBuf, String)>,
}

impl Planned {
    /// A file that is reported but not written.
    fn report(report: FileReport) -> Self {
        Planned {
            report,
            write: None,
            remove: None,
            sourcemap: None,
        }
    }

    /// A file that is written with `bytes`.
    fn write(report: FileReport, path: &Path, bytes: Vec<u8>) -> Self {
        Planned {
            report,
            write: Some((path.to_path_buf(), bytes)),
            remove: None,
            sourcemap: None,
        }
    }

    /// Write the file, delete the map it orphans, and write its private map.
    fn commit(&self) -> Result<()> {
        if let Some((path, bytes)) = &self.write {
            fs::write(path, bytes).map_err(|e| Error::io(path, e))?;
            // A missing file is fine: another chunk may have named the same map.
            if let Some(map) = &self.remove {
                let _ = fs::remove_file(map);
            }
        }
        if let Some((map_path, json)) = &self.sourcemap {
            if let Some(parent) = map_path.parent() {
                fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
            }
            fs::write(map_path, json).map_err(|e| Error::io(map_path, e))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::FileStatus;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    fn tmp_dir() -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!(
            "estrogen-obf-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn a_vendor_sourcemappingurl_naming_a_proxy_does_not_overlap() {
        // A vendored transport whose source map filename carries a proxy-name
        // token (scramjet.js.map, as the upstream scramjet bundle ships) must not
        // fail closed. The proxy-name rename of "scramjet" falls inside the
        // sourceMappingURL comment the strip deletes; the rename is dropped, the
        // comment is stripped, and the file obfuscates cleanly.
        let dir = tmp_dir();
        let vendor = dir.join("vendor");
        fs::create_dir_all(&vendor).unwrap();
        let js = vendor.join("transport.js");
        fs::write(
            &js,
            "globalThis.scramjet = 1;\n//# sourceMappingURL=scramjet.js.map\n",
        )
        .unwrap();
        let obf = Obfuscator::new(Options {
            seed: Some(b"s".to_vec()),
            ..Options::default()
        })
        .unwrap();
        // Before the fix this returned Err("overlapping edits ...").
        obf.obfuscate_dir(&dir).unwrap();
        let out = fs::read_to_string(&js).unwrap();
        assert!(
            !out.contains("sourceMappingURL"),
            "the map comment must be stripped: {out}"
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_site_marker_replaces_the_default_header_everywhere() {
        let dir = tmp_dir();
        fs::write(dir.join("app.js"), "globalThis.a = 'hello world';\n").unwrap();
        fs::write(
            dir.join("index.html"),
            "<!doctype html><title>t</title><script>globalThis.k = 'secretvalue';</script>",
        )
        .unwrap();
        let opts = Options {
            seed: Some(b"marker-seed".to_vec()),
            marker: Some("build 7f3a".to_string()),
            ..Options::default()
        };
        let obf = Obfuscator::new(opts.clone()).unwrap();
        obf.obfuscate_dir(&dir).unwrap();
        for name in ["app.js", "index.html"] {
            let out = fs::read_to_string(dir.join(name)).unwrap();
            assert!(!out.contains("estro.help"), "{name}: {out}");
            assert!(out.contains("build 7f3a"), "{name}: {out}");
        }
        assert!(fs::read_to_string(dir.join("app.js"))
            .unwrap()
            .starts_with("/* build 7f3a */"));
        // A second run recognizes the site marker as protected output.
        let again = Obfuscator::new(opts).unwrap().obfuscate_dir(&dir).unwrap();
        assert!(again
            .files
            .iter()
            .all(|f| matches!(f.status, FileStatus::Skipped(SkipReason::AlreadyProcessed))));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn no_header_output_repeats_and_checks_without_a_comment() {
        for legacy_empty_marker in [false, true] {
            let dir = tmp_dir();
            fs::write(dir.join("app.js"), "globalThis.a = 'hello world';\n").unwrap();
            fs::write(
                dir.join("index.html"),
                "<!doctype html><title>t</title><script>globalThis.k = 'secretvalue';</script>",
            )
            .unwrap();
            fs::write(
                dir.join("cloak.svg"),
                "<?xml version=\"1.0\"?><svg><script>globalThis.svg = 'svg secret';</script></svg>",
            )
            .unwrap();
            let opts = Options {
                seed: Some(b"no-header-seed".to_vec()),
                header: legacy_empty_marker,
                marker: legacy_empty_marker.then(String::new),
                ..Options::default()
            };
            Obfuscator::new(opts.clone())
                .unwrap()
                .obfuscate_dir(&dir)
                .unwrap();
            for name in ["app.js", "index.html"] {
                let out = fs::read_to_string(dir.join(name)).unwrap();
                assert!(!out.contains("estro.help"), "{name}: {out}");
                assert!(!out.contains("/* generated by"), "{name}: {out}");
                assert!(!out.contains("<!-- generated by"), "{name}: {out}");
            }
            let once = snapshot(&dir);

            // A new obfuscator recognizes the generated structure, not process
            // state, just as a repeat CLI or watch pass does.
            let again = Obfuscator::new(opts.clone())
                .unwrap()
                .obfuscate_dir(&dir)
                .unwrap();
            assert!(
                again.files.iter().all(|file| matches!(
                    file.status,
                    FileStatus::Skipped(SkipReason::AlreadyProcessed)
                )),
                "{:#?}",
                again.files
            );
            assert_eq!(snapshot(&dir), once);

            let checked = Obfuscator::new(Options {
                check: true,
                ..opts
            })
            .unwrap()
            .obfuscate_dir(&dir)
            .unwrap();
            assert!(checked.check_failures().is_empty());
            assert!(checked.files.iter().all(|file| matches!(
                file.status,
                FileStatus::Skipped(SkipReason::AlreadyProcessed)
            )));
            assert_eq!(snapshot(&dir), once);
            fs::remove_dir_all(&dir).ok();
        }
    }

    #[test]
    fn no_header_scans_the_output_after_removing_generated_comments() {
        let dir = tmp_dir();
        fs::write(dir.join("app.js"), "globalThis.a = 'hello world';\n").unwrap();
        fs::write(
            dir.join("index.html"),
            "<!doctype html><title>t</title><script>globalThis.k = 'secretvalue';</script>",
        )
        .unwrap();
        Obfuscator::new(Options {
            seed: Some(b"header-canary".to_vec()),
            header: false,
            canaries: vec![canary("estro.help")],
            ..Options::default()
        })
        .unwrap()
        .obfuscate_dir(&dir)
        .unwrap();
        for name in ["app.js", "index.html"] {
            let out = fs::read_to_string(dir.join(name)).unwrap();
            assert!(!out.contains("estro.help"), "{name}: {out}");
        }
        fs::remove_dir_all(&dir).ok();

        let dir = tmp_dir();
        let path = dir.join("app.js");
        let source = "const leakedIdent = 'hello world';";
        fs::write(&path, source).unwrap();
        let err = Obfuscator::new(Options {
            header: false,
            vm: false,
            minify: false,
            canaries: vec![canary("leakedIdent")],
            ..Options::default()
        })
        .unwrap()
        .obfuscate_dir(&dir)
        .unwrap_err();
        assert!(matches!(err, Error::Canary { .. }), "{err}");
        assert_eq!(fs::read_to_string(&path).unwrap(), source);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn no_header_decoder_less_javascript_inserts_no_fingerprint() {
        let source =
            "function add(first, second) { return first + second; }\nvar result = add(1, 2);";
        let mut outputs = Vec::new();
        for header in [true, false] {
            let dir = tmp_dir();
            let path = dir.join("app.cjs");
            fs::write(&path, source).unwrap();
            Obfuscator::new(Options {
                seed: Some(b"decoder-less-seed".to_vec()),
                header,
                vm: false,
                ..Options::default()
            })
            .unwrap()
            .obfuscate_dir(&dir)
            .unwrap();
            outputs.push(fs::read_to_string(&path).unwrap());
            fs::remove_dir_all(&dir).ok();
        }
        let without = outputs.pop().unwrap();
        let with_header = outputs.pop().unwrap();
        assert_eq!(
            without,
            with_header.replacen(&format!("/* {} */", crate::format::MARKER), "", 1)
        );
        assert!(!crate::format::has_generated_decoder(&without));
        assert!(!crate::watermark::marked_js(&without));
        crate::pass::ensure_js_reparses(Path::new("app.cjs"), &without).unwrap();
    }

    #[test]
    fn no_header_shared_runtime_is_recognized_on_a_repeat_run() {
        let dir = tmp_dir();
        fs::write(dir.join("app.mjs"), "export const answer = 42;").unwrap();
        let opts = Options {
            seed: Some(b"shared-no-header".to_vec()),
            header: false,
            shared_runtime: true,
            ..Options::default()
        };
        Obfuscator::new(opts.clone())
            .unwrap()
            .obfuscate_dir(&dir)
            .unwrap();
        let shared = dir.join(crate::vm::shared_runtime_filename());
        let runtime = fs::read_to_string(&shared).unwrap();
        assert!(runtime.starts_with("export const V="));
        assert!(!runtime.contains(crate::format::MARKER));
        let once = snapshot(&dir);

        let again = Obfuscator::new(opts.clone())
            .unwrap()
            .obfuscate_dir(&dir)
            .unwrap();
        assert!(again.files.iter().all(|file| matches!(
            file.status,
            FileStatus::Skipped(SkipReason::AlreadyProcessed)
        )));
        assert_eq!(snapshot(&dir), once);

        let checked = Obfuscator::new(Options {
            check: true,
            ..opts
        })
        .unwrap()
        .obfuscate_dir(&dir)
        .unwrap();
        assert!(checked.check_failures().is_empty());
        assert_eq!(snapshot(&dir), once);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn no_header_markup_only_output_is_naturally_idempotent() {
        let dir = tmp_dir();
        let html = dir.join("index.html");
        let svg = dir.join("cloak.svg");
        fs::write(&html, "<title>Fracital</title><p>plain</p>").unwrap();
        fs::write(
            &svg,
            "<svg><title>Fracital</title><path d=\"M0 0h1\"/></svg>",
        )
        .unwrap();
        let opts = Options {
            header: false,
            minify_html: false,
            optimize_svg: false,
            canaries: vec![canary("Fracital")],
            ..Options::default()
        };
        Obfuscator::new(opts.clone())
            .unwrap()
            .obfuscate_dir(&dir)
            .unwrap();
        assert_eq!(
            fs::read_to_string(&html).unwrap(),
            "<title>Workspace</title><p>plain</p>"
        );
        assert_eq!(
            fs::read_to_string(&svg).unwrap(),
            "<svg><title>Workspace</title><path d=\"M0 0h1\"/></svg>"
        );
        let once = snapshot(&dir);
        let checked = Obfuscator::new(Options {
            check: true,
            ..opts
        })
        .unwrap()
        .obfuscate_dir(&dir)
        .unwrap();
        assert!(checked.check_failures().is_empty());
        assert!(checked
            .files
            .iter()
            .all(|file| matches!(file.status, FileStatus::Skipped(SkipReason::NothingToHide))));
        assert_eq!(snapshot(&dir), once);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_no_header_file_is_still_canary_scanned_when_recognized() {
        let dir = tmp_dir();
        let path = dir.join("app.js");
        fs::write(&path, "globalThis.a = 'hello world';").unwrap();
        Obfuscator::new(Options {
            header: false,
            ..Options::default()
        })
        .unwrap()
        .obfuscate_dir(&dir)
        .unwrap();
        fs::write(
            &path,
            format!(
                "{}\nglobalThis.leak = 'latecanary';",
                fs::read_to_string(&path).unwrap()
            ),
        )
        .unwrap();
        let err = Obfuscator::new(Options {
            canaries: vec![canary("latecanary")],
            ..Options::default()
        })
        .unwrap()
        .obfuscate_dir(&dir)
        .unwrap_err();
        assert!(matches!(err, Error::Canary { .. }), "{err}");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_marker_that_breaks_a_comment_or_holds_a_canary_is_refused() {
        for marker in ["a */ b", "a --> b", "two\nlines"] {
            let err = Obfuscator::new(Options {
                marker: Some(marker.to_string()),
                ..Options::default()
            })
            .err()
            .expect("refused");
            assert!(matches!(err, Error::Config { .. }), "{marker}: {err}");
        }
        let err = Obfuscator::new(Options {
            marker: Some("built by Fracital".to_string()),
            canaries: vec![crate::options::Canary {
                value: "Fracital".to_string(),
                reason: String::new(),
                word: false,
            }],
            ..Options::default()
        })
        .err()
        .expect("refused");
        assert!(err.to_string().contains("Fracital"), "{err}");

        let err = Obfuscator::new(Options {
            header: false,
            marker: Some("build 7f3a".to_string()),
            ..Options::default()
        })
        .err()
        .expect("conflicting header settings refused");
        assert!(err.to_string().contains("--no-header"), "{err}");
    }

    #[test]
    fn a_plain_icon_svg_has_nothing_to_hide_and_passes_a_check() {
        // An icon with no script, text, proxy name or canary is left alone and
        // is not a miss: `--check` on a fully processed dist must pass. With
        // optimization on, the icon is already minimal, so nothing changes.
        for optimize_svg in [false, true] {
            let dir = tmp_dir();
            let svg = dir.join("icon.svg");
            let original = r#"<svg viewBox="0 0 1 1"><path d="M0 0h1"/></svg>"#;
            fs::write(&svg, original).unwrap();
            let obf = Obfuscator::new(Options {
                check: true,
                optimize_svg,
                ..Options::default()
            })
            .unwrap();
            let report = obf.obfuscate_dir(&dir).unwrap();
            assert_eq!(
                report.files[0].status,
                crate::report::FileStatus::Skipped(SkipReason::NothingToHide),
                "optimize_svg = {optimize_svg}"
            );
            assert!(!report.has_unprotected());
            assert_eq!(fs::read_to_string(&svg).unwrap(), original);
            fs::remove_dir_all(&dir).ok();
        }
    }

    #[test]
    fn an_untouched_file_with_a_canary_fails_closed() {
        // No pass changes this SVG, so the canary scan on the untouched path is
        // what catches it.
        let dir = tmp_dir();
        fs::write(
            dir.join("icon.svg"),
            r#"<svg viewBox="0 0 1 1"><path id="Fracital" d="M0 0h1"/></svg>"#,
        )
        .unwrap();
        let obf = Obfuscator::new(Options {
            optimize_svg: false,
            canaries: vec![crate::options::Canary {
                value: "Fracital".to_string(),
                reason: String::new(),
                word: false,
            }],
            ..Options::default()
        })
        .unwrap();
        let err = obf.obfuscate_dir(&dir).unwrap_err();
        assert!(matches!(err, Error::Canary { .. }), "{err}");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn every_file_holding_a_canary_is_reported() {
        let dir = tmp_dir();
        fs::write(dir.join("a.txt"), "Fracital").unwrap();
        fs::write(dir.join("b.txt"), "RnJhY2l0YWw=").unwrap();
        fs::write(dir.join("c.js"), "console.log('Fracital');").unwrap();
        let obf = Obfuscator::new(Options {
            canaries: vec![crate::options::Canary {
                value: "Fracital".to_string(),
                reason: String::new(),
                word: false,
            }],
            ..Options::default()
        })
        .unwrap();
        let err = obf.obfuscate_dir(&dir).unwrap_err();
        let Error::Canaries(all) = &err else {
            panic!("expected every leak, got {err}");
        };
        // The JS chunk is protected, so only the two text files leak.
        assert_eq!(all.len(), 2, "{err}");
        assert!(err.is_canary());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn every_canary_in_one_file_is_reported() {
        // Two canaries in one stylesheet and two in one page: four hits, each
        // named, from one run, and nothing written.
        let dir = tmp_dir();
        fs::write(
            dir.join("a.css"),
            ".scramjet{color:red}.scramitize{color:blue}",
        )
        .unwrap();
        fs::write(
            dir.join("b.html"),
            "<html><body><p>scramjet</p><a href=\"/scramitize/\">x</a></body></html>",
        )
        .unwrap();
        let before = snapshot(&dir);
        let obf = Obfuscator::new(Options {
            canaries: vec![canary("scramjet"), canary("scramitize")],
            ..Options::default()
        })
        .unwrap();
        let err = obf.obfuscate_dir(&dir).unwrap_err();
        let Error::Canaries(all) = &err else {
            panic!("expected every hit, got {err}");
        };
        assert_eq!(all.len(), 4, "{err}");
        let text = err.to_string();
        assert!(text.starts_with("4 canary hits in 2 files"), "{text}");
        for (file, value) in [
            ("a.css", "scramjet"),
            ("a.css", "scramitize"),
            ("b.html", "scramjet"),
            ("b.html", "scramitize"),
        ] {
            assert!(
                all.iter()
                    .any(|e| matches!(e, Error::Canary { path, literal }
                    if path.ends_with(file) && literal == value)),
                "{file} {value} missing: {text}"
            );
        }
        assert_eq!(snapshot(&dir), before);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_report_lists_the_names_a_vm_wrapper_keeps_plain() {
        // A classic script's globals and a module's exports must keep their
        // names for other scripts to link; the report names them, so a site
        // learns `var scramjet` ships as `var scramjet;` without a canary.
        let dir = tmp_dir();
        fs::write(
            dir.join("classic.js"),
            "var scramjet = 1; function boot() { return scramjet; } let ready = boot();",
        )
        .unwrap();
        fs::write(
            dir.join("lib.mjs"),
            "export const epoxyInfo = {}; export default 1; export function make() {}",
        )
        .unwrap();
        let report = Obfuscator::new(Options {
            seed: Some(b"seed".to_vec()),
            ..Options::default()
        })
        .unwrap()
        .obfuscate_dir(&dir)
        .unwrap();
        let names = |file: &str| {
            report
                .files
                .iter()
                .find(|f| f.path.ends_with(file))
                .map(|f| f.plain_names.clone())
                .unwrap()
        };
        assert_eq!(names("classic.js"), ["scramjet", "boot", "ready"]);
        assert_eq!(names("lib.mjs"), ["epoxyInfo", "make"]);
        let json = crate::report::run_json(Some(&report), None, &[]);
        let files = json["files"].as_array().unwrap();
        assert!(files
            .iter()
            .any(|f| f["plainNames"] == serde_json::json!(["scramjet", "boot", "ready"])));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn an_empty_proxy_names_list_sends_vendor_files_to_the_vm() {
        let dir = tmp_dir();
        fs::create_dir_all(dir.join("vendor")).unwrap();
        fs::write(
            dir.join("vendor/rt.js"),
            "globalThis.scramjetReady = () => 'scramjet up';",
        )
        .unwrap();
        let mut options = Options {
            seed: Some(b"seed".to_vec()),
            ..Options::default()
        };
        options.proxy.names.clear();
        let report = Obfuscator::new(options)
            .unwrap()
            .obfuscate_dir(&dir)
            .unwrap();
        let file = &report.files[0];
        assert!(
            matches!(file.protection, Some(crate::report::Protection::Vm(_))),
            "{:?}",
            file.protection
        );
        // Nothing renamed: the VM hides the name, and no substitute appears.
        let text = fs::read_to_string(dir.join("vendor/rt.js")).unwrap();
        assert!(!text.contains("scramjet"));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_report_says_how_each_chunk_was_protected() {
        use crate::report::{Fallback, Protection};
        let dir = tmp_dir();
        fs::write(dir.join("vm.js"), "export const a = 'hello world';\n").unwrap();
        fs::write(
            dir.join("dec.js"),
            "@d class A {}\nfunction d(c) { return c; }\nconsole.log('x', A);\n",
        )
        .unwrap();
        fs::write(dir.join("skip.js"), "console.log('kept off the VM');\n").unwrap();
        let obf = Obfuscator::new(Options {
            no_vm_globs: vec!["skip.js".to_string()],
            ..Options::default()
        })
        .unwrap();
        let report = obf.obfuscate_dir(&dir).unwrap();
        let of = |name: &str| {
            report
                .files
                .iter()
                .find(|f| f.path.ends_with(name))
                .and_then(|f| f.protection.clone())
                .unwrap()
        };
        assert!(of("vm.js").is_vm());
        assert_eq!(
            of("dec.js"),
            Protection::Literals(Fallback::Declined("decorated class".to_string()))
        );
        assert_eq!(of("skip.js"), Protection::Literals(Fallback::NoVmGlob));
        assert_eq!(report.not_vm().len(), 2);

        let off = Obfuscator::new(Options {
            vm: false,
            ..Options::default()
        })
        .unwrap();
        let dir2 = tmp_dir();
        fs::write(dir2.join("a.js"), "console.log('hello world');\n").unwrap();
        let report = off.obfuscate_dir(&dir2).unwrap();
        assert_eq!(
            report.files[0].protection,
            Some(Protection::Literals(Fallback::VmOff))
        );
        fs::remove_dir_all(&dir).ok();
        fs::remove_dir_all(&dir2).ok();
    }

    #[test]
    fn a_run_obfuscates_a_js_chunk_in_place() {
        let dir = tmp_dir();
        let js = dir.join("app.js");
        let original = "const a = 'hello world';\n";
        fs::write(&js, original).unwrap();

        let obf = Obfuscator::new(Options::default()).unwrap();
        let report = obf.obfuscate_dir(&dir).unwrap();

        // The literal pass rewrote the file: the plaintext is gone, the marker
        // and the decoder are in, and the chunk is reported as obfuscated.
        let written = fs::read_to_string(&js).unwrap();
        assert_ne!(written, original);
        assert!(!written.contains("'hello world'"));
        assert!(written.contains(crate::format::MARKER));
        assert_eq!(report.total(), 1);
        assert!(!report.has_unprotected());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn map_and_css_are_skipped() {
        let dir = tmp_dir();
        fs::write(dir.join("app.js.map"), "{}").unwrap();
        fs::write(dir.join("styles.css"), "body{}").unwrap();

        let obf = Obfuscator::new(Options::default()).unwrap();
        let report = obf.obfuscate_dir(&dir).unwrap();
        assert_eq!(report.skipped(), 2);
        assert!(!report.has_unprotected());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn already_obfuscated_js_is_skipped() {
        let dir = tmp_dir();
        let body = format!("/* {} */ const a = 1;", crate::format::MARKER);
        fs::write(dir.join("done.js"), &body).unwrap();

        let obf = Obfuscator::new(Options::default()).unwrap();
        let report = obf.obfuscate_dir(&dir).unwrap();
        assert_eq!(report.skipped(), 1);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn parse_error_aborts_the_run() {
        let dir = tmp_dir();
        fs::write(dir.join("bad.js"), "function (((").unwrap();

        let obf = Obfuscator::new(Options::default()).unwrap();
        let err = obf.obfuscate_dir(&dir).unwrap_err();
        assert!(matches!(err, Error::Parse { .. }));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn check_mode_writes_nothing() {
        let dir = tmp_dir();
        let js = dir.join("app.js");
        let original = "const a = 'x';\n";
        fs::write(&js, original).unwrap();

        let opts = Options {
            check: true,
            ..Options::default()
        };
        let obf = Obfuscator::new(opts).unwrap();
        let report = obf.obfuscate_dir(&dir).unwrap();
        assert_eq!(fs::read_to_string(&js).unwrap(), original);
        assert_eq!(report.total(), 1);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn sourcemap_strip_helper_only_strips_a_trailing_comment() {
        assert!(sourcemap_strip_edit("const a=1;").is_none());
        assert!(sourcemap_strip_edit("x\n//# sourceMappingURL=a.map").is_some());
        assert!(sourcemap_strip_edit("//@ sourceMappingURL=a.map\n").is_some());
        // A match with real code after it is not a bundler link; leave it.
        assert!(sourcemap_strip_edit("//# sourceMappingURL=a.map\ncode()").is_none());
    }

    #[test]
    fn sourcemappingurl_is_stripped_from_output() {
        let dir = tmp_dir();
        let js = dir.join("app.js");
        fs::write(&js, "const a = 'x';\n//# sourceMappingURL=app.js.map\n").unwrap();

        let opts = Options {
            seed: Some(b"seed".to_vec()),
            ..Options::default()
        };
        let obf = Obfuscator::new(opts).unwrap();
        obf.obfuscate_dir(&dir).unwrap();
        let out = fs::read_to_string(&js).unwrap();
        assert!(
            !out.contains("sourceMappingURL"),
            "map link survived: {out}"
        );
        fs::remove_dir_all(&dir).ok();
    }

    fn quiet() -> Obfuscator {
        Obfuscator::new(Options {
            seed: Some(b"seed".to_vec()),
            ..Options::default()
        })
        .unwrap()
    }

    #[test]
    fn no_vm_glob_keeps_a_chunk_on_the_literal_pool_path() {
        let dir = tmp_dir();
        fs::create_dir_all(dir.join("controller")).unwrap();
        let source = "function inject(a) { return [a + '/inject.js']; }\nglobalThis.text = inject.toString();\n";
        fs::write(dir.join("controller/ctl.js"), source).unwrap();
        fs::write(dir.join("app.js"), source).unwrap();
        let obf = Obfuscator::new(Options {
            no_vm_globs: vec!["controller/ctl*.js".to_string()],
            seed: Some(b"no vm seed".to_vec()),
            ..Options::default()
        })
        .unwrap();
        obf.obfuscate_dir(&dir).unwrap();
        let kept = fs::read_to_string(dir.join("controller/ctl.js")).unwrap();
        let app = fs::read_to_string(dir.join("app.js")).unwrap();
        assert!(
            app.contains("JSON.parse("),
            "unmatched chunk did not VM compile"
        );
        assert!(
            !kept.contains("JSON.parse("),
            "a no-VM glob match was VM compiled: {kept}"
        );
        assert!(
            !kept.contains("/inject.js"),
            "the literal-pool path left a string in plaintext: {kept}"
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn invalid_no_vm_glob_is_a_config_error() {
        let result = Obfuscator::new(Options {
            no_vm_globs: vec!["[".to_string()],
            ..Options::default()
        });
        assert!(result.is_err(), "an invalid no-VM glob was accepted");
    }

    #[test]
    fn opt_in_module_glob_vm_compiles_var_only_chunk_without_classic_global_changes() {
        let dir = tmp_dir();
        fs::create_dir_all(dir.join("_astro")).unwrap();
        let source = "var hidden = 1; globalThis.moduleResult = hidden + 2;";
        fs::write(dir.join("_astro/module.js"), source).unwrap();
        fs::write(dir.join("classic.js"), source).unwrap();
        let obf = Obfuscator::new(Options {
            module_globs: vec!["_astro/*.js".to_string()],
            seed: Some(b"module seed".to_vec()),
            ..Options::default()
        })
        .unwrap();
        obf.obfuscate_dir(&dir).unwrap();
        let module = fs::read_to_string(dir.join("_astro/module.js")).unwrap();
        let classic = fs::read_to_string(dir.join("classic.js")).unwrap();
        assert!(
            module.contains("JSON.parse("),
            "known ESM did not VM compile"
        );
        // The classic copy VM-compiles too, but keeps `hidden` a page global:
        // the wrapper declares it natively, so run as a classic script it is
        // the same non-configurable global property the source creates.
        assert!(
            classic.contains("JSON.parse("),
            "classic did not VM compile"
        );
        assert!(
            classic.contains("var hidden;"),
            "classic script lost its global declaration"
        );
        if std::process::Command::new("node")
            .arg("--version")
            .output()
            .is_ok()
        {
            let observe = "require('vm').runInThisContext(process.argv[1]);console.log(JSON.stringify(\
                [hidden,moduleResult,Object.getOwnPropertyDescriptor(globalThis,'hidden').configurable]))";
            for code in [source, classic.as_str()] {
                let out = std::process::Command::new("node")
                    .args(["-e", observe, code])
                    .output()
                    .expect("run node");
                assert!(
                    out.status.success(),
                    "{}",
                    String::from_utf8_lossy(&out.stderr)
                );
                assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "[1,3,false]");
            }
        }
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn invalid_module_glob_fails_before_writing_output() {
        let err = Obfuscator::new(Options {
            module_globs: vec!["[".to_string()],
            ..Options::default()
        });
        assert!(matches!(err, Err(Error::Config { .. })));
    }

    #[test]
    fn a_stripped_local_map_is_deleted_with_the_comment() {
        let dir = tmp_dir();
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(
            dir.join("app.js"),
            "const a = 'x';\n//# sourceMappingURL=app.js.map\n",
        )
        .unwrap();
        fs::write(dir.join("app.js.map"), "{\"sourcesContent\":[\"secret\"]}").unwrap();
        // A sibling dir reference, and a map whose chunk never links it.
        fs::write(
            dir.join("sub/b.js"),
            "const b = 'y';\n//# sourceMappingURL=../b.js.map\n",
        )
        .unwrap();
        fs::write(dir.join("b.js.map"), "{}").unwrap();
        fs::write(dir.join("unlinked.js.map"), "{}").unwrap();

        quiet().obfuscate_dir(&dir).unwrap();

        assert!(!fs::read_to_string(dir.join("app.js"))
            .unwrap()
            .contains("sourceMappingURL"));
        assert!(!dir.join("app.js.map").exists(), "linked map survived");
        assert!(
            !dir.join("b.js.map").exists(),
            "../ map inside dist survived"
        );
        assert!(
            !dir.join("unlinked.js.map").exists(),
            "unlinked map survived"
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_remote_or_outside_map_is_left_alone() {
        let outer = tmp_dir();
        let dir = outer.join("dist");
        fs::create_dir_all(&dir).unwrap();
        fs::write(outer.join("out.js.map"), "{}").unwrap();
        fs::write(dir.join("remote.js.map"), "{}").unwrap();
        fs::write(dir.join("data.js.map"), "{}").unwrap();
        let cases = [
            ("a.js", "../out.js.map"),
            ("b.js", "https://cdn.example/remote.js.map"),
            ("c.js", "/remote.js.map"),
            ("d.js", "data:application/json;base64,e30="),
            ("e.js", "missing.js.map"),
        ];
        for (name, url) in cases {
            fs::write(
                dir.join(name),
                format!("const a = 'x';\n//# sourceMappingURL={url}\n"),
            )
            .unwrap();
        }

        quiet().obfuscate_dir(&dir).unwrap();

        assert!(
            outer.join("out.js.map").exists(),
            "map outside dist deleted"
        );
        assert!(
            !dir.join("remote.js.map").exists(),
            "orphan map remained served"
        );
        assert!(!dir.join("data.js.map").exists());
        fs::remove_dir_all(&outer).ok();
    }

    #[test]
    fn a_map_is_not_modified_but_fails_check_mode() {
        let dir = tmp_dir();
        fs::write(
            dir.join("app.js"),
            "const a = 'x';\n//# sourceMappingURL=app.js.map\n",
        )
        .unwrap();
        fs::write(dir.join("app.js.map"), "{}").unwrap();
        let obf = Obfuscator::new(Options {
            seed: Some(b"seed".to_vec()),
            check: true,
            ..Options::default()
        })
        .unwrap();
        let err = obf.obfuscate_dir(&dir).unwrap_err();
        assert!(matches!(err, Error::Config { .. }));
        assert!(dir.join("app.js.map").exists());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn orphan_maps_in_nested_dirs_are_removed_even_without_comments() {
        let dir = tmp_dir();
        fs::create_dir_all(dir.join("assets/maps")).unwrap();
        fs::write(dir.join("app with spaces.js"), "console.log('ready');").unwrap();
        fs::write(
            dir.join("assets/maps/entry.js.map"),
            r#"{"sourcesContent":["plain source"]}"#,
        )
        .unwrap();
        quiet().obfuscate_dir(&dir).unwrap();
        assert!(!dir.join("assets/maps/entry.js.map").exists());
        assert!(fs::read_to_string(dir.join("app with spaces.js"))
            .unwrap()
            .contains(crate::format::MARKER));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn refuses_to_write_private_source_maps_under_served_dist() {
        let dir = tmp_dir();
        let maps = dir.join("private-maps");
        fs::write(dir.join("app.js"), "console.log('hello');").unwrap();
        let obf = Obfuscator::new(Options {
            sourcemap_dir: Some(maps),
            ..Options::default()
        })
        .unwrap();
        let err = obf.obfuscate_dir(&dir).unwrap_err();
        assert!(matches!(err, Error::Config { .. }));
        assert_eq!(
            fs::read_to_string(dir.join("app.js")).unwrap(),
            "console.log('hello');",
            "a rejected private map path must not change the app"
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_css_file_with_spaces_in_its_name_is_minified() {
        let dir = tmp_dir();
        let css = dir.join("glass - dark.css");
        fs::write(&css, "/* theme */\n.a {\n    color: #ffffff;\n}\n").unwrap();
        let report = quiet().obfuscate_dir(&dir).unwrap();
        let out = fs::read_to_string(&css).unwrap();
        assert!(
            !out.contains("theme") && out.contains(".a"),
            "not minified: {out}"
        );
        let fr = report.files.iter().find(|f| f.path == css).unwrap();
        assert_eq!(fr.kind, FileKind::Other);
        assert_eq!(fr.status, FileStatus::Obfuscated, "spaced css was skipped");
        fs::remove_dir_all(&dir).ok();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_empty_css_file_has_nothing_to_hide_not_a_policy_skip() {
        // Not "not a processed type", and not a miss that fails `--check`.
        let dir = tmp_dir();
        let css = dir.join("glass - light.css");
        fs::write(&css, "").unwrap();
        let report = quiet().obfuscate_dir(&dir).unwrap();
        let fr = report.files.iter().find(|f| f.path == css).unwrap();
        assert_eq!(fr.status, FileStatus::Skipped(SkipReason::NothingToHide));
        assert!(!report.has_unprotected());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_surviving_canary_fails_the_build() {
        let dir = tmp_dir();
        let js = dir.join("app.js");
        // "Fracital" is an identifier, not a string, so the literal pass does
        // not touch it; the output scan must catch the leak and fail closed. This
        // exercises the literal-pool path (vm off), where an identifier canary
        // survives; the VM path renames every local to a slot, so there the name
        // is gone (covered by `vm_chunk_leaves_no_plaintext_or_canary`).
        fs::write(&js, "const Fracital = 'x';").unwrap();

        let opts = Options {
            seed: Some(b"seed".to_vec()),
            vm: false,
            canaries: vec![crate::options::Canary {
                value: "Fracital".to_string(),
                reason: String::new(),
                word: false,
            }],
            ..Options::default()
        };
        let obf = Obfuscator::new(opts).unwrap();
        let err = obf.obfuscate_dir(&dir).unwrap_err();
        assert!(matches!(err, Error::Canary { .. }));
        fs::remove_dir_all(&dir).ok();
    }

    fn canary(value: &str) -> crate::options::Canary {
        crate::options::Canary {
            value: value.to_string(),
            reason: String::new(),
            word: false,
        }
    }

    /// Every file under `dir` with its bytes, to compare a tree before and after.
    fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        walk_files(dir)
            .into_iter()
            .map(|p| {
                let bytes = fs::read(&p).unwrap();
                (p, bytes)
            })
            .collect()
    }

    #[test]
    fn a_failing_file_leaves_the_whole_tree_unwritten() {
        // Twelve chunks the VM takes, a page, and two chunks whose identifier
        // spells a canary on the literal-pool path. The run fails, and none of
        // the good files was written either, though they were processed first.
        let dir = tmp_dir();
        for i in 0..12 {
            fs::write(
                dir.join(format!("ok{i}.js")),
                format!("globalThis.v{i} = 'value {i}';"),
            )
            .unwrap();
        }
        fs::write(dir.join("index.html"), "<html><head><title>Home</title></head><body><script>globalThis.t = 'inline';</script></body></html>").unwrap();
        fs::create_dir_all(dir.join("legacy")).unwrap();
        fs::write(dir.join("legacy/a.js"), "const Fracital = 'x';").unwrap();
        fs::write(dir.join("legacy/b.js"), "const Fracital = 'y';").unwrap();
        // And one that does not parse, so the failures are not all canaries.
        fs::write(dir.join("broken.js"), "let = = ;").unwrap();
        fs::write(dir.join("app.js.map"), "{\"version\":3}").unwrap();
        let before = snapshot(&dir);

        let opts = Options {
            seed: Some(b"seed".to_vec()),
            no_vm_globs: vec!["legacy/*.js".to_string()],
            canaries: vec![canary("Fracital")],
            ..Options::default()
        };
        let err = Obfuscator::new(opts)
            .unwrap()
            .obfuscate_dir(&dir)
            .unwrap_err();
        // Every failing file is named. A parse error among canaries makes it
        // `Many`, which is not a canary failure (exit 1, not 3), and its
        // canary entries still reach the JSON report.
        match &err {
            Error::Many(errors) => {
                assert_eq!(errors.len(), 3);
                let text = err.to_string();
                assert!(text.contains("no file was written"), "{text}");
                assert!(
                    text.contains("a.js") && text.contains("b.js") && text.contains("broken.js"),
                    "{text}"
                );
            }
            other => panic!("expected every failure, got {other:?}"),
        }
        assert!(!err.is_canary());
        assert_eq!(snapshot(&dir), before, "a file was written or removed");

        // Without the parse error, both failures are canaries: `Canaries`, and
        // still nothing written.
        fs::remove_file(dir.join("broken.js")).unwrap();
        let before = snapshot(&dir);
        let opts = Options {
            seed: Some(b"seed".to_vec()),
            no_vm_globs: vec!["legacy/*.js".to_string()],
            canaries: vec![canary("Fracital")],
            ..Options::default()
        };
        let err = Obfuscator::new(opts)
            .unwrap()
            .obfuscate_dir(&dir)
            .unwrap_err();
        assert!(
            matches!(&err, Error::Canaries(all) if all.len() == 2),
            "{err:?}"
        );
        assert!(err.is_canary());
        assert_eq!(snapshot(&dir), before, "a file was written or removed");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_passing_run_writes_every_planned_file() {
        let dir = tmp_dir();
        fs::write(dir.join("a.js"), "globalThis.a = 'alpha';").unwrap();
        fs::write(dir.join("b.js"), "globalThis.b = 'beta';").unwrap();
        let report = quiet().obfuscate_dir(&dir).unwrap();
        assert_eq!(report.obfuscated(), 2);
        for f in ["a.js", "b.js"] {
            let text = fs::read_to_string(dir.join(f)).unwrap();
            assert!(text.starts_with("/* "), "{f} was not written");
        }
        fs::remove_dir_all(&dir).ok();
    }

    fn build_scope(names: &[&str], canaries: &[&str]) -> Obfuscator {
        Obfuscator::new(Options {
            seed: Some(b"build-scope".to_vec()),
            canaries: canaries.iter().map(|c| canary(c)).collect(),
            proxy: crate::options::ProxyConfig {
                scope: crate::options::ProxyScope::Build,
                names: names.iter().map(|n| n.to_string()).collect(),
                ..crate::options::ProxyConfig::default()
            },
            ..Options::default()
        })
        .unwrap()
    }

    #[test]
    fn build_scope_renames_a_stylesheet_with_the_scripts() {
        let dir = tmp_dir();
        fs::write(
            dir.join("app.css"),
            ".stomp-panel{color:red}:root{--stomp-accent:blue}",
        )
        .unwrap();
        fs::write(
            dir.join("app.js"),
            "document.body.className = 'stomp-panel';",
        )
        .unwrap();
        let obf = build_scope(&["stomp"], &[]);
        let report = obf.obfuscate_dir(&dir).unwrap();
        let css = fs::read_to_string(dir.join("app.css")).unwrap();
        // The class and the custom property take the name the script's
        // string takes, so the renamed script still matches the stylesheet.
        let renamed = obf.proxy.proxy_replacement("stomp").unwrap();
        assert!(css.contains(&format!(".{renamed}-panel")), "{css}");
        assert!(css.contains(&format!("--{renamed}-accent")), "{css}");
        assert!(!css.to_ascii_lowercase().contains("stomp"), "{css}");
        let fr = report
            .files
            .iter()
            .find(|f| f.path.ends_with("app.css"))
            .unwrap();
        assert_eq!(fr.protection, Some(Protection::Proxy));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn build_scope_ignores_a_proxy_name_in_a_stylesheet_comment() {
        // Minify strips the comment, so the name never ships.
        let dir = tmp_dir();
        fs::write(
            dir.join("app.css"),
            "/* style adapted from Stomp */\n.panel {\n  color: red;\n}\n",
        )
        .unwrap();
        let report = build_scope(&["stomp"], &[]).obfuscate_dir(&dir).unwrap();
        assert_eq!(report.obfuscated(), 1);
        assert!(!fs::read_to_string(dir.join("app.css"))
            .unwrap()
            .to_ascii_lowercase()
            .contains("stomp"));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn build_scope_fails_closed_on_json_and_on_a_proxy_named_file() {
        let dir = tmp_dir();
        fs::write(dir.join("config.json"), "{\"stompUrl\": \"/x\"}").unwrap();
        let err = build_scope(&["stomp"], &[])
            .obfuscate_dir(&dir)
            .unwrap_err();
        assert!(err.to_string().contains("config.json"), "{err}");
        fs::remove_dir_all(&dir).ok();

        let dir = tmp_dir();
        fs::write(dir.join("stomp-client.js"), "globalThis.a = 1;").unwrap();
        let err = build_scope(&["stomp"], &[])
            .obfuscate_dir(&dir)
            .unwrap_err();
        let text = err.to_string();
        assert!(
            text.contains("stomp-client.js") && text.contains("file"),
            "{text}"
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn build_scope_keep_files_leaves_text_files_and_keep_covers_paths() {
        // Bug 40: vibeOS ships license notices and a v86 `fs.json` that name
        // wisp, and serves its proxy at `scripts/stomp/`.
        let keep_files = |keep: &[&str], canaries: &[&str]| {
            Obfuscator::new(Options {
                seed: Some(b"build-scope".to_vec()),
                canaries: canaries.iter().map(|c| canary(c)).collect(),
                proxy: crate::options::ProxyConfig {
                    scope: crate::options::ProxyScope::Build,
                    names: vec!["stomp".to_string(), "wisp".to_string()],
                    keep: keep.iter().map(|k| k.to_string()).collect(),
                    keep_files: vec!["**/LICENSE*".to_string(), "v86/fs.json".to_string()],
                    ..crate::options::ProxyConfig::default()
                },
                ..Options::default()
            })
            .unwrap()
        };
        let dir = tmp_dir();
        fs::write(dir.join("LICENSE.txt"), "Copyright the wisp authors.\n").unwrap();
        fs::create_dir_all(dir.join("v86")).unwrap();
        fs::write(dir.join("v86/fs.json"), "[\"g-wispch.ads\"]").unwrap();
        fs::write(dir.join("other.json"), "[\"g-wispch.ads\"]").unwrap();
        // A text file no glob lists still fails.
        let err = keep_files(&[], &[]).obfuscate_dir(&dir).unwrap_err();
        let text = err.to_string();
        assert!(text.contains("other.json"), "{text}");
        assert!(
            !text.contains("LICENSE.txt") && !text.contains("fs.json\""),
            "{text}"
        );
        fs::remove_file(dir.join("other.json")).unwrap();
        keep_files(&[], &[]).obfuscate_dir(&dir).unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("LICENSE.txt")).unwrap(),
            "Copyright the wisp authors.\n"
        );
        // The canary scan still runs over a kept file.
        let err = keep_files(&[], &["g-wispch.ads"])
            .obfuscate_dir(&dir)
            .unwrap_err();
        assert!(err.is_canary(), "{err}");
        fs::remove_dir_all(&dir).ok();

        // A proxy-named path is not a keep_files case: its references would be
        // renamed. `keep` on the path keeps the path and every reference.
        let dir = tmp_dir();
        fs::create_dir_all(dir.join("scripts/stomp")).unwrap();
        fs::write(
            dir.join("scripts/stomp/Controller.js"),
            "export class StompController {}",
        )
        .unwrap();
        fs::write(
            dir.join("app.js"),
            "import { StompController } from '/scripts/stomp/Controller.js';\nnew StompController();",
        )
        .unwrap();
        let err = keep_files(&[], &[]).obfuscate_dir(&dir).unwrap_err();
        assert!(err.to_string().contains("Controller.js"), "{err}");
        keep_files(&["scripts/stomp/"], &[])
            .obfuscate_dir(&dir)
            .unwrap();
        let app = fs::read_to_string(dir.join("app.js")).unwrap();
        assert!(app.contains("/scripts/stomp/Controller.js"), "{app}");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn build_scope_leaves_files_without_names_as_the_vendor_scope_does() {
        // A JSON file, a stylesheet and an image with no proxy name pass.
        let dir = tmp_dir();
        fs::write(dir.join("config.json"), "{\"url\": \"/x\"}").unwrap();
        fs::write(dir.join("app.css"), ".panel { color: red }").unwrap();
        fs::write(dir.join("logo.png"), [0x89, b'P', b'N', b'G', 0xff, 0xfe]).unwrap();
        fs::write(dir.join("app.js"), "globalThis.a = 'b';").unwrap();
        let report = build_scope(&["stomp"], &[]).obfuscate_dir(&dir).unwrap();
        assert!(report.unprotected().is_empty());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn build_scope_renames_a_page_meta_the_same_as_its_script() {
        // The canary is the meta name: gone only once the markup is renamed,
        // so the markup pass must leave the canary scan to after the rename.
        let dir = tmp_dir();
        fs::write(
            dir.join("cf.html"),
            "<html><head><title>Stomp frame</title><meta name=\"stomp-allowed-origins\" content=\"*\"></head><body></body></html>",
        )
        .unwrap();
        let obf = build_scope(&["stomp"], &["stomp-allowed-origins", "Stomp "]);
        obf.obfuscate_dir(&dir).unwrap();
        let html = fs::read_to_string(dir.join("cf.html")).unwrap();
        let renamed = obf.proxy.proxy_replacement("stomp").unwrap();
        assert!(
            html.contains(&format!("{renamed}-allowed-origins")),
            "meta not renamed: {html}"
        );
        assert!(
            html.contains(crate::format::MARKER),
            "page not marked: {html}"
        );
        assert!(!html.to_ascii_lowercase().contains("stomp"), "{html}");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn build_scope_sends_a_proxy_named_inline_script_to_the_app_transform() {
        // In the vendor scope a body holding only a proxy name takes the proxy
        // transform (renamed in place, readable). In the build scope it is
        // renamed and then protected like any app script: the VM with
        // `inline_vm`, so its comments and member names do not ship.
        let page = "<html><body><script>\n// remembers the page\nwindow.__pmOpened = localStorage.getItem('stomp-tab');\n</script></body></html>";
        let dir = tmp_dir();
        fs::write(dir.join("index.html"), page).unwrap();
        let mut options = Options {
            seed: Some(b"build-scope".to_vec()),
            inline_vm: true,
            ..Options::default()
        };
        options.proxy.scope = crate::options::ProxyScope::Build;
        options.proxy.names = vec!["stomp".to_string()];
        Obfuscator::new(options)
            .unwrap()
            .obfuscate_dir(&dir)
            .unwrap();
        let html = fs::read_to_string(dir.join("index.html")).unwrap();
        for plain in ["remembers the page", "__pmOpened", "stomp"] {
            assert!(!html.contains(plain), "{plain} shipped: {html}");
        }
        assert!(html.contains("JSON.parse("), "not a VM body: {html}");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn an_inline_literal_pool_body_ships_no_comment_or_member_name() {
        // Bug 32: the literal pass encrypts strings and member names, but an
        // inline body was not minified as an external chunk is, so a comment
        // naming the member shipped. Without `inline_vm`, the canary passes
        // and the body still runs.
        let page = "<html><body><script>\n// host page's (pm/main.js __pmTorClient)\nglobalThis.top = { __pmTorClient: 7 };\nglobalThis.r = top.__pmTorClient ?? null;\n</script></body></html>";
        let dir = tmp_dir();
        fs::write(dir.join("error.html"), page).unwrap();
        Obfuscator::new(Options {
            seed: Some(b"inline-literals".to_vec()),
            canaries: vec![canary("__pmTorClient"), canary("pm/main.js")],
            ..Options::default()
        })
        .unwrap()
        .obfuscate_dir(&dir)
        .unwrap();
        let html = fs::read_to_string(dir.join("error.html")).unwrap();
        assert!(!html.contains("host page"), "the comment shipped: {html}");
        let start = html.find("<script>").unwrap() + "<script>".len();
        let end = html.find("</script>").unwrap();
        let body = &html[start..end];
        assert!(!body.contains('\n'), "the body was not collapsed: {body}");
        if std::process::Command::new("node")
            .arg("--version")
            .output()
            .is_ok()
        {
            let out = std::process::Command::new("node")
                .arg("-e")
                .arg(format!("{body};console.log(globalThis.r)"))
                .output()
                .unwrap();
            assert_eq!(
                String::from_utf8_lossy(&out.stdout).trim(),
                "7",
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_vendor_scope_renames_vendor_markup_and_wasm_as_the_reference_does() {
        // `mapProxyMarkup` and `processProxyWasmFile` run on the `vendor` globs.
        let dir = tmp_dir();
        fs::create_dir_all(dir.join("vendor")).unwrap();
        fs::write(
            dir.join("vendor/cf.html"),
            "<html><head><meta name=\"stomp-allowed-origins\" content=\"*\"></head></html>",
        )
        .unwrap();
        fs::write(
            dir.join("app.html"),
            "<html><head><meta name=\"stomp-allowed-origins\" content=\"*\"></head></html>",
        )
        .unwrap();
        fs::write(dir.join("vendor/t.wasm"), wasm_exporting("stomp_open")).unwrap();
        fs::write(dir.join("t.wasm"), wasm_exporting("stomp_open")).unwrap();
        quiet().obfuscate_dir(&dir).unwrap();
        let vendor_html = fs::read_to_string(dir.join("vendor/cf.html")).unwrap();
        assert!(!vendor_html.contains("stomp"), "{vendor_html}");
        let app_html = fs::read_to_string(dir.join("app.html")).unwrap();
        assert!(app_html.contains("stomp-allowed-origins"), "{app_html}");
        assert!(!bytes_contain(
            &fs::read(dir.join("vendor/t.wasm")).unwrap(),
            b"stomp_open"
        ));
        assert!(bytes_contain(
            &fs::read(dir.join("t.wasm")).unwrap(),
            b"stomp_open"
        ));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_compilable_chunk_becomes_a_vm_chunk() {
        let dir = tmp_dir();
        let js = dir.join("app.js");
        // A chunk the VM subset covers, wrapped in an IIFE so it binds no
        // top-level global (a classic script's top-level declaration declines).
        fs::write(
            &js,
            "(() => { const a = 1 + 2; const b = a * 10; return b - 1; })();\n",
        )
        .unwrap();

        let obf = Obfuscator::new(Options {
            seed: Some(b"vm-seed".to_vec()),
            ..Options::default()
        })
        .unwrap();
        let report = obf.obfuscate_dir(&dir).unwrap();

        let out = fs::read_to_string(&js).unwrap();
        assert!(out.contains(crate::format::MARKER));
        // The VM runtime and its entry call are present. A VM chunk decodes its
        // program with `JSON.parse(...)` and ends in the `)();` entry call; a
        // literal-pool chunk does neither. The runtime is mangled, so it carries
        // no `createRuntime`/`run` tokens to key on.
        assert!(out.contains("JSON.parse("), "runtime missing: {out}");
        assert!(out.trim_end().ends_with(")();"), "vm entry call missing");
        assert_eq!(report.total(), 1);
        assert!(!report.has_unprotected());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_chunk_outside_the_subset_falls_back_to_literals() {
        let dir = tmp_dir();
        let js = dir.join("app.js");
        // Direct eval still requires a native lexical environment and remains
        // deliberately outside the VM subset. A `debugger` statement now has
        // a real VM instruction, so it must no longer be used as a fallback
        // fixture. The literal-pool fallback must still encrypt the string.
        fs::write(
            &js,
            "export const greeting = 'hello world'; eval('greeting');\n",
        )
        .unwrap();

        let obf = Obfuscator::new(Options {
            seed: Some(b"fb-seed".to_vec()),
            ..Options::default()
        })
        .unwrap();
        obf.obfuscate_dir(&dir).unwrap();

        let out = fs::read_to_string(&js).unwrap();
        assert!(out.contains(crate::format::MARKER));
        assert!(!out.contains("'hello world'"), "string must be encrypted");
        // The literal-pool decoder is present, and the VM runtime is not: this
        // chunk took the fallback path.
        assert!(out.contains("=(function(){"), "literal decoder missing");
        assert!(!out.contains("JSON.parse("), "should not be a vm chunk");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn vm_chunk_leaves_no_plaintext_or_canary() {
        let dir = tmp_dir();
        let js = dir.join("app.js");
        // A compilable chunk whose string value and binding name are both
        // canaries. The VM encrypts the program (so the string never ships in the
        // clear) and renames the local to a slot (so the name is gone), and the
        // output scan finds neither, so the build does not fail closed.
        fs::write(
            &js,
            "(() => { const secretBrand = 'topSecretValue'; return secretBrand; })();\n",
        )
        .unwrap();

        let obf = Obfuscator::new(Options {
            seed: Some(b"canary-seed".to_vec()),
            canaries: vec![
                crate::options::Canary {
                    value: "topSecretValue".to_string(),
                    reason: String::new(),
                    word: false,
                },
                crate::options::Canary {
                    value: "secretBrand".to_string(),
                    reason: String::new(),
                    word: false,
                },
            ],
            ..Options::default()
        })
        .unwrap();
        let report = obf.obfuscate_dir(&dir).unwrap();

        let out = fs::read_to_string(&js).unwrap();
        assert!(out.contains("JSON.parse("), "expected a vm chunk");
        assert!(!out.contains("topSecretValue"), "string canary leaked");
        assert!(!out.contains("secretBrand"), "name canary leaked");
        assert!(!report.has_unprotected());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn sourcemap_off_appends_no_url_to_the_served_chunk() {
        let dir = tmp_dir();
        let js = dir.join("app.js");
        fs::write(&js, "const a = 'hello';\n").unwrap();
        let obf = Obfuscator::new(Options {
            seed: Some(b"s".to_vec()),
            ..Options::default()
        })
        .unwrap();
        obf.obfuscate_dir(&dir).unwrap();
        let out = fs::read_to_string(&js).unwrap();
        assert!(
            !out.contains("sourceMappingURL"),
            "the served chunk must carry no sourceMappingURL"
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn sourcemap_on_writes_a_valid_v3_map_outside_the_tree() {
        let dir = tmp_dir();
        let maps = tmp_dir();
        let js = dir.join("app.js");
        let src = "const a = 'hello';\nexport const b = `t${a}`;\n";
        fs::write(&js, src).unwrap();
        // The private map traces the edits against the source. A minified chunk is
        // reprinted and so carries no edit-based map (see
        // `a_minified_literal_chunk_writes_no_map`), so the map is a feature of the
        // edit-preserving mode; turn minify off to exercise it.
        let obf = Obfuscator::new(Options {
            seed: Some(b"s".to_vec()),
            sourcemap_dir: Some(maps.clone()),
            minify: false,
            // The edit-list map is a feature of the non-VM path; a VM chunk has
            // no edit map, and an export chunk now VM-compiles, so pin the VM off
            // to exercise the map, which is the documented debug-map workflow.
            vm: false,
            ..Options::default()
        })
        .unwrap();
        obf.obfuscate_dir(&dir).unwrap();

        // The served chunk still carries no map reference: the map sits apart.
        let out = fs::read_to_string(&js).unwrap();
        assert!(!out.contains("sourceMappingURL"));

        // The map is written under the maps dir, not next to the build.
        let map_path = maps.join("app.js.map");
        assert!(
            map_path.exists(),
            "the map must be written under the sourcemap dir"
        );
        assert!(!dir.join("app.js.map").exists());
        let v: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&map_path).unwrap()).unwrap();
        assert_eq!(v["version"], 3);
        assert_eq!(v["sources"][0], "app.js");
        assert_eq!(v["sourcesContent"][0], src);
        assert!(!v["mappings"].as_str().unwrap().is_empty());
        fs::remove_dir_all(&dir).ok();
        fs::remove_dir_all(&maps).ok();
    }

    #[test]
    fn sourcemap_columns_follow_header_removal_and_marker_replacement() {
        let source = "export const greeting = 'hello world';\nconsole.log(greeting);\n";
        let run = |header: bool, marker: Option<&str>| {
            let dir = tmp_dir();
            let maps = tmp_dir();
            let js = dir.join("app.js");
            fs::write(&js, source).unwrap();
            Obfuscator::new(Options {
                seed: Some(b"header-map".to_vec()),
                sourcemap_dir: Some(maps.clone()),
                minify: false,
                vm: false,
                header,
                marker: marker.map(str::to_string),
                ..Options::default()
            })
            .unwrap()
            .obfuscate_dir(&dir)
            .unwrap();
            let code = fs::read_to_string(&js).unwrap();
            let map = fs::read_to_string(maps.join("app.js.map")).unwrap();
            fs::remove_dir_all(&dir).ok();
            fs::remove_dir_all(&maps).ok();
            (code, map)
        };
        let default_header = format!("/* {} */", crate::format::MARKER);
        for (header, marker, prefix) in [
            (true, None, default_header),
            (false, None, String::new()),
            (true, Some("map build"), "/* map build */".to_string()),
        ] {
            let (code, map) = run(header, marker);
            if prefix.is_empty() {
                assert!(!code.starts_with("/*"));
            } else {
                assert!(code.starts_with(&prefix), "{code}");
            }
            let value: serde_json::Value = serde_json::from_str(&map).unwrap();
            let decoded = crate::sourcemap::decode_mappings(value["mappings"].as_str().unwrap());
            assert!(
                decoded.contains(&(0, prefix.len() as i64, 0, 0)),
                "decoder start should follow the {prefix:?} header: {decoded:?}"
            );
        }
        let (_, with_header) = run(true, None);
        let (_, without_header) = run(false, None);
        assert_ne!(with_header, without_header);
    }

    #[test]
    fn sourcemap_is_omitted_when_header_removal_changes_unedited_text() {
        let dir = tmp_dir();
        let maps = tmp_dir();
        let js = dir.join("app.js");
        fs::write(
            &js,
            format!(
                "const greeting = 'hello world'; // /* {} */\n",
                crate::format::MARKER
            ),
        )
        .unwrap();
        Obfuscator::new(Options {
            seed: Some(b"header-outside-edits".to_vec()),
            sourcemap_dir: Some(maps.clone()),
            minify: false,
            vm: false,
            header: false,
            ..Options::default()
        })
        .unwrap()
        .obfuscate_dir(&dir)
        .unwrap();
        assert!(!maps.join("app.js.map").exists());
        crate::pass::ensure_js_reparses(&js, &fs::read_to_string(&js).unwrap()).unwrap();
        fs::remove_dir_all(&dir).ok();
        fs::remove_dir_all(&maps).ok();
    }

    // Final JS minification tests.

    #[test]
    fn a_minified_literal_chunk_is_a_single_line() {
        let dir = tmp_dir();
        let js = dir.join("app.js");
        // A multi-line chunk forced onto the literal edit-and-splice path (the VM
        // compiles this export now, so pin it off to test the minified literal
        // printing). Its string holds a `\n`.
        let src = "export function greet(name) {\n    const hi = 'hello\\nthere';\n    return hi + name;\n}\n";
        fs::write(&js, src).unwrap();

        let obf = Obfuscator::new(Options {
            seed: Some(b"min-seed".to_vec()),
            vm: false,
            ..Options::default()
        })
        .unwrap();
        obf.obfuscate_dir(&dir).unwrap();

        let out = fs::read_to_string(&js).unwrap();
        // One line: the user's string with the `\n` was encrypted into the pool
        // (base64, no newline), so nothing in the output carries a newline at all.
        assert_eq!(out.lines().count(), 1, "expected one line: {out:?}");
        assert!(!out.contains('\n'), "a stray newline survived: {out:?}");
        // Still a marked, obfuscated, re-parsing chunk with no plaintext.
        assert!(out.starts_with(&format!("/* {} */", crate::format::MARKER)));
        assert!(!out.contains("'hello"), "plaintext string survived: {out}");
        crate::pass::ensure_js_reparses(&js, &out).unwrap();
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn minify_off_keeps_the_multi_line_edit_output() {
        let dir = tmp_dir();
        let js = dir.join("app.js");
        let src = "export function greet(name) {\n    const hi = 'hello there';\n    return hi + name;\n}\n";
        fs::write(&js, src).unwrap();

        let obf = Obfuscator::new(Options {
            seed: Some(b"min-seed".to_vec()),
            minify: false,
            // The VM compiles this export; pin it off to keep the edit output.
            vm: false,
            ..Options::default()
        })
        .unwrap();
        obf.obfuscate_dir(&dir).unwrap();

        let out = fs::read_to_string(&js).unwrap();
        // The edit-and-splice output keeps the source's own line breaks: the
        // function body still spans several lines.
        assert!(
            out.lines().count() > 1,
            "edit output should be multi-line: {out:?}"
        );
        assert!(out.contains(crate::format::MARKER));
        assert!(!out.contains("'hello there'"), "string must be encrypted");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn minify_on_and_off_protect_the_same_chunk() {
        // The minified line and the edit-preserving output are two printings of
        // the same obfuscated chunk under one seed. Both drop the plaintext, both
        // carry the marker, and the only difference is the line count. Behavioral
        // equivalence (both decode to the same string in a JS engine) is covered
        // by the node round-trip in the hand-off, which a unit test cannot run.
        let run = |minify: bool| {
            let dir = tmp_dir();
            let js = dir.join("app.js");
            fs::write(
                &js,
                "export function f() {\n    return 'protected secret';\n}\n",
            )
            .unwrap();
            let obf = Obfuscator::new(Options {
                seed: Some(b"eq-seed".to_vec()),
                minify,
                // Compare the two literal printings; the VM would replace both.
                vm: false,
                ..Options::default()
            })
            .unwrap();
            obf.obfuscate_dir(&dir).unwrap();
            let out = fs::read_to_string(&js).unwrap();
            fs::remove_dir_all(&dir).ok();
            out
        };
        let on = run(true);
        let off = run(false);
        for out in [&on, &off] {
            assert!(!out.contains("'protected secret'"));
            assert!(out.contains(crate::format::MARKER));
            crate::pass::ensure_js_reparses(Path::new("app.js"), out).unwrap();
        }
        assert_eq!(on.lines().count(), 1);
        assert!(off.lines().count() > 1);
    }

    #[test]
    fn a_minified_literal_chunk_writes_no_map() {
        let dir = tmp_dir();
        let maps = tmp_dir();
        let js = dir.join("app.js");
        fs::write(&js, "export function f() {\n    return 'x';\n}\n").unwrap();
        let obf = Obfuscator::new(Options {
            seed: Some(b"map-seed".to_vec()),
            sourcemap_dir: Some(maps.clone()),
            // minify on by default; pin the VM off so this tests the minified
            // literal path (the VM would also write no map, but for a different
            // reason).
            vm: false,
            ..Options::default()
        })
        .unwrap();
        obf.obfuscate_dir(&dir).unwrap();
        // No private map for a reprinted chunk: the single line does not line up
        // with the source, the same as the VM and optimized-SVG paths.
        assert!(
            !maps.join("app.js.map").exists(),
            "a minified chunk must not write an edit-based map"
        );
        fs::remove_dir_all(&dir).ok();
        fs::remove_dir_all(&maps).ok();
    }

    #[test]
    fn a_canary_still_fails_closed_with_minify_on() {
        let dir = tmp_dir();
        let js = dir.join("app.js");
        // The identifier canary survives the literal pass and the reprint, so the
        // post-minify scan must still catch it and fail the build.
        fs::write(&js, "export const Fracital = 'x';\n").unwrap();
        let obf = Obfuscator::new(Options {
            seed: Some(b"seed".to_vec()),
            vm: false,
            canaries: vec![crate::options::Canary {
                value: "Fracital".to_string(),
                reason: String::new(),
                word: false,
            }],
            ..Options::default()
        })
        .unwrap();
        let err = obf.obfuscate_dir(&dir).unwrap_err();
        assert!(matches!(err, Error::Canary { .. }));
        fs::remove_dir_all(&dir).ok();
    }

    // SVG asset optimization tests.

    /// A fat SVG: an XML declaration, a comment, editor metadata, indentation
    /// and over-precise numbers, all of which the default job set strips or
    /// shortens.
    const FAT_SVG: &str = r##"<?xml version="1.0" encoding="UTF-8"?>
<!-- an icon -->
<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24">
    <metadata>editor junk here</metadata>
    <g fill="none">
        <path d="M12.00000,2.000000 L22.0000000,22.00000 Z" fill="#000000"></path>
    </g>
</svg>
"##;

    #[test]
    fn a_run_optimizes_an_svg_asset() {
        let dir = tmp_dir();
        let svg = dir.join("icon.svg");
        fs::write(&svg, FAT_SVG).unwrap();

        let obf = Obfuscator::new(Options {
            seed: Some(b"svg-seed".to_vec()),
            ..Options::default()
        })
        .unwrap();
        let report = obf.obfuscate_dir(&dir).unwrap();

        let out = fs::read_to_string(&svg).unwrap();
        assert!(out.len() < FAT_SVG.len(), "the svg should shrink: {out}");
        assert!(
            out.to_ascii_lowercase().contains("<svg"),
            "root lost: {out}"
        );
        assert!(!out.contains("editor junk"), "metadata survived: {out}");
        // The optimized asset is written and reported as a change.
        assert_eq!(report.obfuscated(), 1);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn optimize_svg_off_leaves_an_svg_asset_unchanged() {
        let dir = tmp_dir();
        let svg = dir.join("icon.svg");
        fs::write(&svg, FAT_SVG).unwrap();

        let obf = Obfuscator::new(Options {
            optimize_svg: false,
            seed: Some(b"svg-seed".to_vec()),
            ..Options::default()
        })
        .unwrap();
        obf.obfuscate_dir(&dir).unwrap();

        // With optimization off and no cloak content, the file is untouched.
        assert_eq!(fs::read_to_string(&svg).unwrap(), FAT_SVG);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_canary_in_an_optimized_svg_fails_the_build() {
        let dir = tmp_dir();
        let svg = dir.join("brand.svg");
        // Fat enough to shrink (metadata and whitespace go), with the canary in
        // visible text the optimizer keeps.
        let src = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"40\" height=\"10\">\n    <metadata>junk junk junk</metadata>\n    <text x=\"0\" y=\"8\">Fracital</text>\n</svg>\n";
        fs::write(&svg, src).unwrap();

        let obf = Obfuscator::new(Options {
            seed: Some(b"svg-seed".to_vec()),
            canaries: vec![crate::options::Canary {
                value: "Fracital".to_string(),
                reason: String::new(),
                word: false,
            }],
            ..Options::default()
        })
        .unwrap();
        let err = obf.obfuscate_dir(&dir).unwrap_err();
        assert!(
            matches!(err, Error::Canary { .. }),
            "expected a canary error"
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_cloak_svg_is_not_optimized() {
        let dir = tmp_dir();
        let svg = dir.join("cloak.svg");
        // A cloak: lots of whitespace the optimizer would collapse, but it carries
        // an inline script, so the optimizer leaves it for the markup pass, which
        // protects the script body and keeps the rest of the document as is.
        let src =
            "<svg xmlns=\"http://www.w3.org/2000/svg\">\n    <script>var a = 1;</script>\n</svg>\n";
        fs::write(&svg, src).unwrap();

        let obf = Obfuscator::new(Options {
            seed: Some(b"svg-seed".to_vec()),
            ..Options::default()
        })
        .unwrap();
        obf.obfuscate_dir(&dir).unwrap();

        // Not optimized: the whitespace around the script survives. The script
        // body itself is protected.
        let out = fs::read_to_string(&svg).unwrap();
        assert!(out.contains("\n    <script>"), "{out}");
        assert!(out.ends_with("</script>\n</svg>\n"), "{out}");
        assert!(!out.contains("var a = 1"), "{out}");
        fs::remove_dir_all(&dir).ok();
    }

    // HTML and CSS asset minification tests.

    #[test]
    fn a_run_minifies_an_html_shell() {
        let dir = tmp_dir();
        let html = dir.join("index.html");
        let src = "<!doctype html>\n<html>\n    <head>\n        <!-- c -->\n        <title>Home</title>\n    </head>\n    <body>\n        <p>hi</p>\n    </body>\n</html>\n";
        fs::write(&html, src).unwrap();

        let obf = Obfuscator::new(Options {
            seed: Some(b"html-seed".to_vec()),
            ..Options::default()
        })
        .unwrap();
        let report = obf.obfuscate_dir(&dir).unwrap();

        let out = fs::read_to_string(&html).unwrap();
        assert!(out.len() < src.len(), "the shell should shrink: {out}");
        assert!(!out.contains("<!-- c -->"), "comment survived: {out}");
        assert!(out.to_lowercase().contains("<title>home</title>"));
        assert_eq!(report.obfuscated(), 1);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_canary_in_an_html_body_fails_the_build() {
        let dir = tmp_dir();
        let html = dir.join("index.html");
        // The canary sits in body text the cloak pass does not neutralize, so the
        // post-minify canary scan must catch it.
        let src =
            "<!doctype html>\n<html>\n    <body>\n        <p>Fracital</p>\n    </body>\n</html>\n";
        fs::write(&html, src).unwrap();

        let obf = Obfuscator::new(Options {
            seed: Some(b"html-seed".to_vec()),
            canaries: vec![crate::options::Canary {
                value: "Fracital".to_string(),
                reason: String::new(),
                word: false,
            }],
            ..Options::default()
        })
        .unwrap();
        let err = obf.obfuscate_dir(&dir).unwrap_err();
        assert!(
            matches!(err, Error::Canary { .. }),
            "expected a canary error"
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_run_minifies_a_css_file() {
        let dir = tmp_dir();
        let css = dir.join("app.css");
        let src = "/* x */\n.a {\n    color: #ffffff;\n    margin: 0px;\n}\n";
        fs::write(&css, src).unwrap();

        let obf = Obfuscator::new(Options {
            seed: Some(b"css-seed".to_vec()),
            ..Options::default()
        })
        .unwrap();
        let report = obf.obfuscate_dir(&dir).unwrap();

        let out = fs::read_to_string(&css).unwrap();
        assert!(out.len() < src.len(), "the stylesheet should shrink: {out}");
        assert!(!out.contains("/* x */"), "comment survived: {out}");
        assert!(out.contains(".a"), "selector lost: {out}");
        assert_eq!(report.obfuscated(), 1);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_canary_in_a_css_file_fails_the_build() {
        let dir = tmp_dir();
        let css = dir.join("brand.css");
        // A content string carrying the canary, in a stylesheet fat enough to
        // parse and shrink.
        let src =
            "/* comment */\n.logo::after {\n    content: \"Fracital\";\n    color: #ffffff;\n}\n";
        fs::write(&css, src).unwrap();

        let obf = Obfuscator::new(Options {
            seed: Some(b"css-seed".to_vec()),
            canaries: vec![crate::options::Canary {
                value: "Fracital".to_string(),
                reason: String::new(),
                word: false,
            }],
            ..Options::default()
        })
        .unwrap();
        let err = obf.obfuscate_dir(&dir).unwrap_err();
        assert!(
            matches!(err, Error::Canary { .. }),
            "expected a canary error"
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn minify_off_leaves_html_and_css_unchanged() {
        let dir = tmp_dir();
        let html = dir.join("index.html");
        let css = dir.join("app.css");
        let html_src =
            "<!doctype html>\n<html>\n    <body>\n        <p>hi</p>\n    </body>\n</html>\n";
        let css_src = "/* x */\n.a {\n    color: #ffffff;\n}\n";
        fs::write(&html, html_src).unwrap();
        fs::write(&css, css_src).unwrap();

        let obf = Obfuscator::new(Options {
            minify_html: false,
            minify_css: false,
            seed: Some(b"off-seed".to_vec()),
            ..Options::default()
        })
        .unwrap();
        obf.obfuscate_dir(&dir).unwrap();

        assert_eq!(fs::read_to_string(&html).unwrap(), html_src);
        assert_eq!(fs::read_to_string(&css).unwrap(), css_src);
        fs::remove_dir_all(&dir).ok();
    }

    // Vendor pipeline tests.
    use crate::options::{Rewrite, VendorInput, VendorMode};

    fn write(path: &Path, content: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn vendor_opts(vendor: Vec<VendorInput>) -> Options {
        Options {
            seed: Some(b"vendor-seed".to_vec()),
            vendor,
            ..Options::default()
        }
    }

    fn input(from: &Path, to: &str, mode: VendorMode, stamp: bool) -> VendorInput {
        VendorInput {
            from: from.display().to_string(),
            to: to.to_string(),
            mode,
            stamp,
            rewrite: Vec::new(),
            module: false,
        }
    }

    #[test]
    fn build_vendors_a_folder_under_a_stamped_neutral_name() {
        let pkg = tmp_dir();
        write(&pkg.join("sw.js"), "export const n = 1;\n");
        let dist = tmp_dir();

        let opts = vendor_opts(vec![input(&pkg, "assets", VendorMode::Verbatim, true)]);
        let obf = Obfuscator::new(opts).unwrap();
        let report = obf.build(&dist).unwrap();

        let stamp = vendor::mint_stamp(Some(b"vendor-seed"), &[]).unwrap();
        let dest = dist.join("assets").join(format!("sw.{stamp}.js"));
        assert!(dest.exists(), "stamped file missing: {}", dest.display());
        assert_eq!(fs::read_to_string(&dest).unwrap(), "export const n = 1;\n");
        assert_eq!(report.vendored(), 1);
        fs::remove_dir_all(&pkg).ok();
        fs::remove_dir_all(&dist).ok();
    }

    #[test]
    fn build_obfuscate_mode_runs_the_pass() {
        let pkg = tmp_dir();
        write(&pkg.join("app.js"), "const a = 'secret value';\n");
        let dist = tmp_dir();

        let opts = vendor_opts(vec![input(&pkg, "a", VendorMode::Obfuscate, false)]);
        let obf = Obfuscator::new(opts).unwrap();
        let report = obf.build(&dist).unwrap();

        let dest = dist.join("a").join("app.js");
        let out = fs::read_to_string(&dest).unwrap();
        assert!(out.contains(crate::format::MARKER));
        assert!(!out.contains("'secret value'"));
        assert_eq!(report.vendored(), 1);
        assert!(report.protected_files().any(|f| f.path == dest));
        fs::remove_dir_all(&pkg).ok();
        fs::remove_dir_all(&dist).ok();
    }

    #[test]
    fn build_rewrite_interpolates_the_stamp() {
        let pkg = tmp_dir();
        write(&pkg.join("loader.js"), "load('epoxy.wasm');\n");
        let dist = tmp_dir();

        let mut vi = input(&pkg, "assets", VendorMode::Verbatim, true);
        vi.rewrite = vec![Rewrite {
            find: "epoxy.wasm".to_string(),
            to: "ln.{stamp}.wasm".to_string(),
            ..Rewrite::default()
        }];
        let obf = Obfuscator::new(vendor_opts(vec![vi])).unwrap();
        obf.build(&dist).unwrap();

        let stamp = vendor::mint_stamp(Some(b"vendor-seed"), &[]).unwrap();
        let dest = dist.join("assets").join(format!("loader.{stamp}.js"));
        let out = fs::read_to_string(&dest).unwrap();
        assert!(
            out.contains(&format!("ln.{stamp}.wasm")),
            "rewrite missing: {out}"
        );
        assert!(!out.contains("epoxy.wasm"));
        fs::remove_dir_all(&pkg).ok();
        fs::remove_dir_all(&dist).ok();
    }

    #[test]
    fn build_verbatim_strips_sourcemappingurl() {
        let pkg = tmp_dir();
        write(
            &pkg.join("t.js"),
            "const a = 1;\n//# sourceMappingURL=t.js.map\n",
        );
        let dist = tmp_dir();
        let obf = Obfuscator::new(vendor_opts(vec![input(
            &pkg,
            "v",
            VendorMode::Verbatim,
            false,
        )]))
        .unwrap();
        obf.build(&dist).unwrap();

        let out = fs::read_to_string(dist.join("v").join("t.js")).unwrap();
        assert!(
            !out.contains("sourceMappingURL"),
            "map link survived: {out}"
        );
        assert!(out.contains("const a = 1;"));
        fs::remove_dir_all(&pkg).ok();
        fs::remove_dir_all(&dist).ok();
    }

    #[test]
    fn build_is_deterministic_under_a_seed() {
        let pkg = tmp_dir();
        write(&pkg.join("app.js"), "const a = 'x';\n");
        let run = |dist: &Path| {
            let obf = Obfuscator::new(vendor_opts(vec![input(
                &pkg,
                "a",
                VendorMode::Obfuscate,
                true,
            )]))
            .unwrap();
            obf.build(dist).unwrap();
        };
        let d1 = tmp_dir();
        let d2 = tmp_dir();
        run(&d1);
        run(&d2);
        let stamp = vendor::mint_stamp(Some(b"vendor-seed"), &[]).unwrap();
        let name = format!("app.{stamp}.js");
        assert_eq!(
            fs::read_to_string(d1.join("a").join(&name)).unwrap(),
            fs::read_to_string(d2.join("a").join(&name)).unwrap()
        );
        fs::remove_dir_all(&pkg).ok();
        fs::remove_dir_all(&d1).ok();
        fs::remove_dir_all(&d2).ok();
    }

    #[test]
    fn build_fails_closed_on_a_canary_in_a_vendored_file() {
        let pkg = tmp_dir();
        write(&pkg.join("t.js"), "// Fracital internal\nconst a = 1;\n");
        let dist = tmp_dir();
        let opts = Options {
            canaries: vec![crate::options::Canary {
                value: "Fracital".to_string(),
                reason: String::new(),
                word: false,
            }],
            ..vendor_opts(vec![input(&pkg, "v", VendorMode::Verbatim, false)])
        };
        let obf = Obfuscator::new(opts).unwrap();
        let err = obf.build(&dist).unwrap_err();
        assert!(matches!(err, Error::Canary { .. }));
        fs::remove_dir_all(&pkg).ok();
        fs::remove_dir_all(&dist).ok();
    }

    #[test]
    fn build_resolves_a_glob_from() {
        let pkg = tmp_dir();
        write(&pkg.join("keep.js"), "const a = 1;\n");
        write(&pkg.join("skip.css"), "body{}\n");
        let dist = tmp_dir();
        let glob = format!("{}/**/*.js", pkg.display());
        let obf = Obfuscator::new(vendor_opts(vec![VendorInput {
            from: glob,
            to: "g".to_string(),
            mode: VendorMode::Verbatim,
            stamp: false,
            rewrite: Vec::new(),
            module: false,
        }]))
        .unwrap();
        obf.build(&dist).unwrap();
        assert!(dist.join("g").join("keep.js").exists());
        assert!(!dist.join("g").join("skip.css").exists());
        fs::remove_dir_all(&pkg).ok();
        fs::remove_dir_all(&dist).ok();
    }

    #[test]
    fn build_writes_a_vendor_manifest() {
        let pkg = tmp_dir();
        write(&pkg.join("sw.js"), "export const n = 1;\n");
        let dist = tmp_dir();

        let opts = vendor_opts(vec![input(&pkg, "assets", VendorMode::Verbatim, true)]);
        let obf = Obfuscator::new(opts).unwrap();
        obf.build(&dist).unwrap();

        let stamp = vendor::mint_stamp(Some(b"vendor-seed"), &[]).unwrap();
        let manifest = dist.join("estrogen-vendor-manifest.json");
        assert!(manifest.exists(), "the manifest must be written under dist");
        let v: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&manifest).unwrap()).unwrap();
        assert_eq!(v["stamp"], stamp);
        // The public path maps to the stamped served path, both relative to dist.
        assert_eq!(
            v["files"]["assets/sw.js"],
            serde_json::Value::String(format!("assets/sw.{stamp}.js"))
        );
        fs::remove_dir_all(&pkg).ok();
        fs::remove_dir_all(&dist).ok();
    }

    /// A classic package script vendored into a directory `module_globs`
    /// covers keeps its classic globals: its kind comes from its own syntax.
    #[test]
    fn a_vendored_classic_script_ignores_module_globs() {
        if std::process::Command::new("node")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("SKIP: Node unavailable");
            return;
        }
        let pkg = tmp_dir();
        write(
            &pkg.join("uv.bundle.js"),
            "var shared = 41;\nfunction bump() { return shared + 1; }\n",
        );
        let dist = tmp_dir();
        let opts = Options {
            module_globs: vec!["_astro/*.js".into(), "**/*.js".into()],
            ..vendor_opts(vec![input(&pkg, "_astro", VendorMode::Obfuscate, false)])
        };
        let report = Obfuscator::new(opts).unwrap().build(&dist).unwrap();
        let out = dist.join("_astro").join("uv.bundle.js");
        assert!(report
            .files
            .iter()
            .any(|f| f.path == out && f.is_protected()));
        let code = fs::read_to_string(&out).unwrap();
        assert!(
            code.contains("JSON.parse("),
            "the vendored script runs in the VM"
        );
        let run = std::process::Command::new("node")
            .arg("-e")
            .arg(format!(
                "require('vm').runInThisContext(require('fs').readFileSync({:?},'utf8'));\
                 console.log(bump(), typeof shared)",
                out.display().to_string()
            ))
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "42 number");
        fs::remove_dir_all(&pkg).ok();
        fs::remove_dir_all(&dist).ok();
    }

    #[test]
    fn a_vendored_sw_js_takes_the_vm_not_the_proxy_path() {
        // The default `[proxy]` globs name `**/sw.js` and `**/vendor/**`. A
        // vendored file is not matched against them, and a walked file is
        // matched on its dist-relative path, so a dist inside a `vendor`
        // folder still takes the VM.
        let pkg = tmp_dir();
        write(
            &pkg.join("sw.js"),
            "var scramjet = 'scramjet';\nself.go = function () { return scramjet; };\n",
        );
        let outer = tmp_dir();
        let dist = outer.join("vendor").join("dist");
        write(
            &dist.join("app.js"),
            "var epoxy = 'epoxy'; self.e = epoxy;\n",
        );
        let opts = vendor_opts(vec![input(&pkg, "private", VendorMode::Obfuscate, false)]);
        let report = Obfuscator::new(opts).unwrap().build(&dist).unwrap();
        for out in [dist.join("private").join("sw.js"), dist.join("app.js")] {
            assert!(report
                .files
                .iter()
                .any(|f| f.path == out && f.is_protected()));
            let code = fs::read_to_string(&out).unwrap();
            assert!(
                code.contains("JSON.parse("),
                "{} runs in the VM",
                out.display()
            );
        }
        fs::remove_dir_all(&pkg).ok();
        fs::remove_dir_all(&outer).ok();
    }

    #[test]
    fn a_proxy_glob_file_without_proxy_names_takes_the_vm() {
        // Under the default `[proxy]` globs a site's own `sw.js` is selected,
        // but with no proxy name there is nothing to rename: it must not ship
        // unchanged. One that names a proxy keeps the proxy path.
        let dist = tmp_dir();
        write(
            &dist.join("sw.js"),
            "self.addEventListener('fetch', function (e) { e.respondWith(fetch(e.request)); });\n",
        );
        write(
            &dist.join("vendor").join("sw.js"),
            "self.scramjet = { prefix: '/scramjet/' };\n",
        );
        let opts = Options {
            seed: Some(b"proxy-fallthrough".to_vec()),
            ..Options::default()
        };
        let report = Obfuscator::new(opts).unwrap().obfuscate_dir(&dist).unwrap();
        let own = fs::read_to_string(dist.join("sw.js")).unwrap();
        assert!(
            own.contains("JSON.parse("),
            "a name-free sw.js runs in the VM"
        );
        assert!(report
            .files
            .iter()
            .any(|f| f.path == dist.join("sw.js") && f.is_protected()));
        let proxy = fs::read_to_string(dist.join("vendor").join("sw.js")).unwrap();
        assert!(
            !proxy.contains("JSON.parse("),
            "a proxy file keeps the proxy path"
        );
        assert!(!proxy.contains("scramjet"), "its proxy names are renamed");
        fs::remove_dir_all(&dist).ok();
    }

    #[test]
    fn build_check_mode_writes_no_manifest() {
        let pkg = tmp_dir();
        write(&pkg.join("sw.js"), "export const n = 1;\n");
        let dist = tmp_dir();
        let opts = Options {
            check: true,
            ..vendor_opts(vec![input(&pkg, "assets", VendorMode::Verbatim, true)])
        };
        let obf = Obfuscator::new(opts).unwrap();
        obf.build(&dist).unwrap();
        assert!(!dist.join("estrogen-vendor-manifest.json").exists());
        fs::remove_dir_all(&pkg).ok();
        fs::remove_dir_all(&dist).ok();
    }

    #[test]
    fn build_fails_when_a_required_rewrite_misses() {
        let pkg = tmp_dir();
        // The loader does not mention the literal the rewrite expects: a reshape.
        write(&pkg.join("loader.js"), "console.log('ready');\n");
        let dist = tmp_dir();

        let mut vi = input(&pkg, "assets", VendorMode::Verbatim, true);
        vi.rewrite = vec![Rewrite {
            find: "epoxy.wasm".to_string(),
            to: "ln.{stamp}.wasm".to_string(),
            ..Rewrite::default()
        }];
        let obf = Obfuscator::new(vendor_opts(vec![vi])).unwrap();
        let err = obf.build(&dist).unwrap_err();
        match err {
            Error::Config { message, .. } => assert!(message.contains("required rewrite")),
            other => panic!("expected a config error, got {other:?}"),
        }
        fs::remove_dir_all(&pkg).ok();
        fs::remove_dir_all(&dist).ok();
    }

    /// A minimal valid wasm module exporting one empty function under `name`.
    fn wasm_exporting(name: &str) -> Vec<u8> {
        let n = name.as_bytes();
        let mut exp = vec![0x01, n.len() as u8];
        exp.extend_from_slice(n);
        exp.extend_from_slice(&[0x00, 0x00]);
        let sec = |id: u8, body: &[u8]| {
            let mut v = vec![id, body.len() as u8];
            v.extend_from_slice(body);
            v
        };
        let mut wasm = vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
        wasm.extend(sec(0x01, &[0x01, 0x60, 0x00, 0x00]));
        wasm.extend(sec(0x03, &[0x01, 0x00]));
        wasm.extend(sec(0x07, &exp));
        wasm.extend(sec(0x0a, &[0x01, 0x02, 0x00, 0x0b]));
        wasm
    }

    #[test]
    fn build_rewrites_a_vendored_wasm_in_its_name_range() {
        let pkg = tmp_dir();
        let wasm = wasm_exporting("epoxy_add");
        fs::write(pkg.join("core.wasm"), &wasm).unwrap();
        let dist = tmp_dir();

        let mut vi = input(&pkg, "assets", VendorMode::Verbatim, true);
        // Same-length rename inside the wasm name range.
        vi.rewrite = vec![Rewrite {
            find: "epoxy".to_string(),
            to: "ln0x0".to_string(),
            ..Rewrite::default()
        }];
        let obf = Obfuscator::new(vendor_opts(vec![vi])).unwrap();
        obf.build(&dist).unwrap();

        let stamp = vendor::mint_stamp(Some(b"vendor-seed"), &[]).unwrap();
        let dest = dist.join("assets").join(format!("core.{stamp}.wasm"));
        // A wasm module is not UTF-8 in general, so read it as bytes.
        let out_bytes = fs::read(&dest).unwrap();
        assert_eq!(out_bytes.len(), wasm.len(), "the module keeps its length");
        assert!(!bytes_contain(&out_bytes, b"epoxy_add"));
        assert!(bytes_contain(&out_bytes, b"ln0x0_add"));
        // It is still a walkable module.
        assert!(crate::wasm::wasm_name_ranges(&out_bytes).is_ok());
        fs::remove_dir_all(&pkg).ok();
        fs::remove_dir_all(&dist).ok();
    }

    fn bytes_contain(haystack: &[u8], needle: &[u8]) -> bool {
        haystack.windows(needle.len()).any(|w| w == needle)
    }
}
