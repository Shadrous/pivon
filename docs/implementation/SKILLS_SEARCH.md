# Skills and search completion

Rust paths below are under `rust/crates/`. Preserve common runtime policy, shared stores and generated bridge ownership.

## K01

**One installer and typed source identity.** IDs: SKILL-1/4. Start: `api/src/skills.rs::SkillCatalog::install_skill`, tools installer, bridge route, Flutter skill model/repository.

Trace consumers and remove the manifest-only success API if dead; otherwise route it to the real installer. Separate repository/ref/URL source from local install path and display name throughout DTOs. Existing local installs lacking source metadata remain inspectable/removable but cannot claim update support. Do not infer repository URLs from skill names. Keep registry instances scoped to their selected skill root and avoid global refresh coupling between tests/runtime owners.

Acceptance: every public installation route invokes the same Rust operation; an installed path is never sent as download source. Legacy installed entries show truthful available actions. Private roots do not contaminate each other. Run tools/API and skill repository tests, regenerate bridge only if signatures change.

## K02

Correction scope: FINDINGS B1-5. Deliver nested remote package resources, validate remote single-file dependencies, enforce bytes while streaming, and preserve existing installs on update/collision/rollback failure. Add private HTTP package fixtures; Local-source success cannot certify remote installation.

**Contained complete skill installation.** IDs: SKILL-3. Start: `tools/src/skills.rs::SkillInstallTool::execute`, source parser and owned staging destination.

Validate destination names and canonical containment before writing: reject absolute/UNC paths, separators, traversal, reserved Windows names and symlink/reparse escapes. Bound download bytes/time and enforce current policy including redirects. Stage and validate real SKILL.md/frontmatter before atomic install; error HTML and empty bodies fail. Include selected repository skill-directory resources without executing scripts. Explicit single-file sources with required missing local resources are incomplete and cannot be reported installed/ready. Stage updates separately so failures preserve the existing install; handle collisions explicitly and clean only owned staging paths.

Acceptance: nested package/resources, valid single file, traversal/reparse escape, bad body, no SKILL.md, timeout, offline/redirect, collision and failed update. Inject downloads into temporary roots. Run tools/API tests. Do not create a second installer to simplify the bridge.

## K03

Correction scope: FINDINGS B1-6. Derive labeled risk independently of manifest risk claims; display unknown permissions and actual source/ref. Update the selected installation root, refresh after install/update, and provide pending/failure handling. Verify callbacks and rendered state, not only DTO fields.

**Truthful skill provenance and controls.** IDs: SKILL-2/4. Start: SkillManifest risk assessment, metadata persisted by K02, Flutter skill manifest dialog and store views.

Keep declared permissions, heuristic risk and established provenance as separate fields. Self-declared verified flags are untrusted metadata; low risk does not prove safety, and absent permissions mean unknown. Show source/ref/content hash where available and clear local/unverified status otherwise. Wire install/update/remove/inspect to real operations, refresh the right root after success, show failure and partial/incomplete reasons, and remove inert buttons/phantom catalog entries. Preserve on-demand full skill loading and compact prompt metadata.

Acceptance: self-asserted verification cannot produce a trusted badge, legacy/no-source entries remain coherent, failed install never appears installed, refresh preserves unrelated roots. Run API/tools and affected widget tests. Design examples belong in isolated tests only.

## T01

**Correct Bayesian rating state.** IDs: TRUST-2/3. Start: `memory/src/trust/bayesian.rs`, `store.rs`, schema/migration, rating API.

Persist sufficient statistics: raw feedback sum/count with a prior applied once, or mathematically equivalent state. Do not feed the smoothed score back as raw mass. Preserve existing smoothed scores as explicitly identified legacy priors because individual historical ratings cannot be reconstructed. Keep seed strength separate from actual feedback count. Use atomic SQL updates for concurrent ratings, normalize domains consistently, reject nonfinite/out-of-range values and preserve feedback during startup seeding.

Acceptance: incremental versus batch calculation, insertion order, concurrent updates, old-schema migration preserving score, invalid numeric input and restart. Run memory/API/tools tests. Do not invent historical ratings or tune seed values to imply validated credibility.

## T02

Current correction: FINDINGS B1C-5. Validate DuckDuckGo field and topic-entry shapes in both existing consumers; malformed nonempty arrays cannot become successful empty searches. Retain supported grouped entries, valid empty responses, findings/URLs and outage reporting. Exercise both consumers with private response fixtures; share parsing only if it reduces duplication without a new abstraction layer. Leave accepted K01–K03/T01 behavior intact.

Correction scope: FINDINGS B1-7. A partial-success fixture must contain real nodes and a failed provider. Preserve those nodes/URLs and report outages; malformed HTTP-200 bodies must not count as successful empty searches. Exercise transport parsing as well as synthesis.

**Search results with honest meaning.** IDs: TRUST-1/3. Start: `memory/src/search_graph` fanout/providers/ranker, deep_search/web_search output, Flutter trust badges/settings.

Label snippets as sources/findings ranked by domain reputation; remove verified-answer/fact-check claims. Ratings count is feedback count, not citations verified. Preserve original URLs/citations and distinguish no matches, some provider failures and all providers unavailable. Keep actual DuckDuckGo/Wikipedia fallbacks under shared current policy; loopback SearXNG remains online search. Label heuristic relevance and curated priors; no new reranker/model is required. Use a small curated fixture to inspect intended ranking behavior without pretending it proves factual accuracy.

Acceptance: total outage and partial success output differ, URLs survive, display counts match persisted data, offline calls remain blocked and known ranking fixture is stable. Run memory/tools and affected widget tests. Excludes new competitive search features.
