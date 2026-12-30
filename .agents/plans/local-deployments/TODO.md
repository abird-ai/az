# Local deployments

Base: `cc2f3fe`

## Committed

### `1476a99` — Library and package layout

- Move the registry and six components into `lib/` and flatten `pkgs/tools/`.
  Keep `inputs.az.lib`, package names and the consumer's Bash re-exec path.

### `957a69a` — Incus manager assignments

- Compare controller, project and actual instance across managers without
  changing local resource names.

### `8767a66` — Deployment declarations and graph exports

- Resolve a granted machine address into a NixOS connection. Check public CNAME
  ownership across zones without changing claim strings or consulting DNS.
- Compare declared Terraform owners and addresses. Reject competing owners. Keep
  graph publication opt-in and preserve inspection-only exports.

### `07e616c` — Recovery holds

- Confirm inactivity and retain the transaction's hold through quiesced backup,
  restore and wipe. Check current grants on interrupted starts and cached
  success.

### `e259ea3` — Local execution progress

- Preserve partial results on driver errors. Distinguish failed checks,
  unconfirmed changes and work not attempted. Report cold-plan blockers and
  recheck indirect producers before releasing consumers.

### `2247b2f` — Native checkout handoff

- Share CI and forced-command argument framing. Verify the parent's exact commit
  before borrowing its checkout. Reject a second patch or sync. Installed
  launchers and callers remain unchanged.

### Managed recovery

- Reconcile resume observations across preparation, promotion and health. Reject
  contradictory receipts and withhold partial probe output.

## Local implementation

Local implementation is complete through `a691774`. The remaining work is
[qualification](#remaining-qualification), not authorization to switch callers.

1. [x] Share move admission and preserve recovery holds and history.
2. [x] Converge controller, worker and CLI move admission. Share the managed
       repo launcher across SSH, sync and moves, including lock handling.
       Installed native parity and cutover remain separate.
3. [x] Preserve the attempt and block replay on worker restart. A standing
       controller retry policy cannot supersede an unknown outcome.
4. [x] M1–M2: derive Incus manager instances and inventory from one opt-in
       assignment, preserving explicit identity and placement.
5. [x] R1–R2: project existing Worker and R2 declarations into the ownership map
       without changing native addresses or taking over state.
6. [x] M3: resolve concrete segment, project, endpoints and Incus policy from
       the same role assignments. No implicit grants to new subnets.
7. [x] R3: bind a Garage client through its authorized registry endpoint and
       per-consumer bucket permissions. Keep the application's credentials and
       restore workflow out of the graph.
8. [x] Keep post-dispatch failures distinct from preflight refusal. A lost
       command reply or nonzero child exit does not prove no target changed.
9. [x] Account for hard memory ceilings and explicit reserve per physical host
       and nested Incus controller. Keep runtime headroom and actual placement
       approval separate.
10. [x] Follow the declared member or reservation to its unique Incus target.
        Keep ambiguous placement explicit and reject shared addresses even when
        the other address family differs.
11. [x] Resolve the executor of a failed step independently of its progress
        label. Check the job and child transaction before replacing an attempt.
12. [x] Bind reviewed retry to the pending projected action before changing job
        generations. Cover rollback during close. Reject an inapplicable retry
        instead of continuing unrelated publication or finalization.
13. [x] Bind materialized jobs to the requested job, transaction and resource.
        Verify submission, retry and status replies against that immutable
        specification before accepting progress or success.
14. [x] Reject a different operation or requested service state in the initial
        materialization reply, even when all IDs match. Share the agent's
        operation decoder; keep policy and environment checks on the host.
15. [x] Preflight the same route resource that dispatch uses. Without an
        explicit override, use the target for setup and cutover and the source
        for rollback, even on a third executor or a shared Incus controller.
16. [x] Preflight the broker operations in the transaction's actual step plan.
        Match copy versus verification, direction, producing resource and root
        mapping. Do not require a broker for rollback without a transfer.
17. [x] Require retained stopped-writer evidence to prove the requested inactive
        state. A successful status job with no expectation or an active
        expectation must not authorize activation.
18. [x] Distinguish absent repository activation from unreadable or in-flight
        evidence when reconciling a prior cutover before rollback. Do not let
        one missing job hide another target that may have started.
19. [x] Preserve rollback progress when rechecking a deployment-first cutover.
        Prior target evidence must not reset a pending rollback job, rewind a
        completed rollback or erase the retained failure on resume.
20. [x] Check the published rollback against observed writer history before
        source adoption or execution. A late target start must not bypass the
        rollback receipt or reuse the pre-cutover hold epoch. Preserve rollback
        before any writer change.
21. [x] Resume a brokered rollback after source activation without replaying the
        barrier or reporting failure after completing the route. Check the
        retained receipt against the required compensation before proceeding.
22. [x] Keep route-only items behind the shared rollback barrier when other
        items need source activation. Match each item's evidence to its actual
        compensation and the evaluated projection. Preserve reverse wave order.
23. [x] Compose an inspection-only gateway route and DNS publication for the
        same public domain. Reuse the origin, claim and grant model; keep
        independent routes and DNS offers available.
24. [x] Support a NixOS gateway between a host-backed HTTPS origin and DNS. Keep
        host dependencies explicit without inventing runtime inputs, Terraform
        outputs or deployment authority.
25. [x] Let a host gateway inspect the origin listener visible to its service.
        Keep the private endpoint separate from the public HTTPS name and
        require both listener access and a route grant.
26. [x] Make the effective website access policy visible for gateway planning.
        Distinguish whole-site and mounted paths, without exposing runtime
        identity settings or treating the route grant as user authorization.
27. [x] Show which consumers depend on a selected producer in the deployment
        graph. Trace hard dependencies across scopes, not ordering-only links.
        Keep impact inspection separate from execution selection and grants.
28. [x] On a local driver error, distinguish unattempted consumers blocked by a
        hard dependency from unrelated work that simply did not run. Keep
        earlier outcomes and the original failure intact.
29. [x] Let a gateway require a named whole-site access policy before binding a
        website origin. A protected mount on a public site must not satisfy that
        requirement. Keep route grants separate from user access.
30. [x] Resolve a PostgreSQL client connection from a managed allocation and the
        caller's permitted service endpoint. Require explicit database, role and
        source service admission. Keep credentials and live database access out
        of deployment inspection.
31. [x] Bind a host-backed PostgreSQL database to an application host in the
        existing deployment graph. Reuse the admitted client settings and
        require an explicit connection grant. Keep the graph inspection-only,
        without introducing a runtime input or changing SQL policy.
32. [x] Plan selected Nix package artifacts alongside NixOS systems from a local
        flake. Show the derivation and desired output without building,
        contacting hosts or invoking providers. Preserve inventory consistency
        and keep saved host comparisons specific to NixOS.
33. [x] Explain which selected targets depend on a blocked host in a saved
        status comparison. Preserve each system's own generation facts and
        transition, and distinguish ordering from hard prerequisites.
34. [x] Let a local Nix artifact select a named package output, such as
        documentation, instead of always using `out`. Keep the planned path,
        exact build selection and exported paths consistent without changing
        managed builds or implicit defaults.
35. [x] Show the selected NixOS configuration, package output or Terraform
        engine and workspace on request in graph inspection. Keep connection
        details, backend settings and live values out of the report.
36. [x] Select several services and resources together by exact scoped names.
        Resolve whole owners once per graph, reject unknown names and keep write
        grants tied to target IDs.
37. [x] Let a gateway require a named policy on a specific website mount. Match
        the published path and route mode without treating that mount as
        protection for the whole site or changing ingress behavior.
38. [x] Let nginx HTTP proxies and routes resolve the upstream visible to a
        named client through the service registry. Respect listener admission
        and placement. Keep existing defaults for callers that don't opt in.
39. [x] Mount an owner-published HTTP backend from another placement using the
        website client's admitted registry endpoint. Preserve the application's
        origin, policy and transport options without copying a local address.
40. [x] Let a website host declare its private service listener dependency in
        the inspection graph. Require an explicit connect grant, retain the
        caller's endpoint outside v1 and select the service host as a
        prerequisite.
41. [x] Let TCP and UDP service proxies use the same named-client admission and
        placement as HTTP ingress. Keep backend selection distinct from stream
        protocol, listener port and SNI routing.
42. [x] Preview desired Nix systems and packages in mixed flake selections. Make
        partial planning explicit, keep Terraform visible but unplanned and
        leave runtime addresses unresolved. No provider or host access.
43. [x] Show declared output names and types and the Terraform readiness output
        in `graph --details`. Distinguish declarations from observations and
        package output selection without exposing values.
44. [x] Trace impact from one declared output of a selected producer. Start with
        consumers of that output, or all hard dependents for a readiness gate.
        Continue along hard edges without changing deployment selection.
45. [x] Resolve each logout hop's upstream for its named ingress client. Use the
        existing registry admission and placement rules without changing public
        redirects, request handling or default upstreams.
46. [x] Project private AI service API URLs for a named registry client. Use the
        admitted HTTP listener for the port, base URL and OpenAI-compatible URL.
        Keep the existing projection for callers without a client.
47. [x] Let AI consumers use projected service API records directly instead of
        silently rebuilding the URL with the default host. Preserve endpoint
        order and model metadata. Render IPv6 host overrides correctly.
48. [x] Let AI deployments expose several HTTP listeners on one registry
        service. Select a named port per API alias and check client admission on
        that port, preserving the `http` shorthand.
49. [x] Project a named listener's allowed client CIDRs by address family. Use
        the caller's placement or co-located Podman subnet. Keep the IPv4-only
        lookup strict and do not change firewall rules.
50. [x] Accept a named client on service-backed HTTP and stream ingress
        declarations. Check listener admission and preserve the client for the
        renderer. Reject competing role overrides and non-service targets.
51. [x] Bracket IPv6 hosts in registry upstreams and private URLs, including
        role lookups and services without a named client. Keep bare addresses
        unchanged for DNS, policy and placement.
52. [x] Accept bare IPv6 addresses in inspection-only service endpoint grants.
        Preserve separate host and port fields and reject URLs, prefixes and
        malformed addresses without relaxing other deployment labels.
53. [x] Show the service and resource selectors owned by each selected target in
        `graph --details`. Use the same scoped names as `bindings` in text and
        JSON without changing selection or authority.
54. [x] Let a placement's `protectedServices` shorthand name the ingress client
        and HTTP listener. Reuse service admission and preserve hostname lists,
        tunnel selection and edge authentication.
55. [x] Let the PostgreSQL allocation owner bind one registry listener for
        application clients. Reject conflicting listener selections without
        changing SQL admission, credentials or unbound allocations.
56. [x] Let an S3 binding request a narrower key prefix within its grant. Match
        complete path segments and keep the granted prefix when omitted. No
        provider changes, credentials or migration.
57. [x] Show the published mount paths, match modes and effective policies on
        resolved website route bindings. Keep them separate from the whole-site
        policy and routing grant, with no backend details or changes to v1.
58. [x] Reject host origins whose effective mount policies contradict a
        protected whole-site policy, even on mounts the gateway did not name.
        Keep protected mounts on public sites valid.
59. [x] Explain why a target is in the selected deployment graph. Trace hard
        dependency paths back to the selecting roots, not unrelated consumers or
        ordering edges. Keep the view inspection-only.
60. [x] Identify a concrete dependency cycle when graph ordering fails.
        Distinguish the loop from downstream targets it blocks and account for
        ordering-only edges between selected targets.
61. [x] Show dependency waves in `graph --details` text and JSON using the
        existing selection order. Keep execution and default output unchanged.
62. [x] Let a gateway require an explicitly public website mount. Match a null
        effective policy, not an omitted policy or missing route.
63. [x] Let a NixOS gateway require a private origin listener on its own route
        grant. Keep the listener optional for existing routes and outside v1.
64. [x] Compare saved NixOS generations in mixed `--nix-only` flake previews.
        Keep Terraform unplanned and trace missing host observations across
        dependencies without contacting hosts or providers.
65. [x] Check that the default package path belongs to the derivation's `out`
        output just as for named outputs. Keep the plan and build selection
        consistent when a package overrides `outPath`.
66. [x] Reject unsupported NixOS exports in flake plans, including mixed
        previews. Share the driver's host I/O rules without narrowing graph
        inspection or resolving runtime addresses.
67. [x] Expose client-aware upstreams and private URLs from the service
        registry. Use the admitted listener and caller placement, including
        co-located containers and IPv6, without changing clientless lookups.
68. [x] Support HTTPS on individual AI API listeners. Carry the selected scheme
        through private and OpenAI-compatible URLs while preserving the HTTP
        default and per-listener admission.
69. [x] Group each backend's native and OpenAI-compatible consumer URLs by exact
        model ID. Keep deployment order and expose only endpoints that declare
        the ID. Do not change inference selection or deployment policy.
70. [x] Carry optional client model IDs from AI service aliases into consumer
        URL groups. Preserve listener admission and unchanged records for
        aliases without model metadata.
71. [x] Show the memory charged to each direct guest in physical and nested
        Incus budgets. Use assignment names and the same hard limits as the
        totals. Keep stopped guests visible and avoid double charging children.
72. [x] Default an Incus fleet host to IPv6 when its attached fabric endpoint
        has only IPv6. Preserve explicit family choices, dual-stack IPv4
        defaults and raw machine settings.
73. [x] Infer the service family for IPv6-only stacks, including config-family
        assembly. Keep IPv4 for dual-stack defaults and reject unavailable
        explicit preferences.
74. [x] Render IPv6 default hosts correctly in nginx instance proxies and
        dynamic routes. Keep explicit upstream lists unchanged.
75. [x] Let nginx resolve the OAuth2 proxy for a named edge client, separately
        from the protected application's client. Keep the local host default and
        reject overrides of an admitted authentication endpoint.
76. [x] Show graph details alongside desired Nix paths on request in flake
        plans. Include unplanned Terraform roots in mixed previews without
        changing selection, status comparison or execution authority.
77. [x] Explain which typed inputs select a dependency in `graph --why`. Show
        only links on the selected paths, including runtime host references,
        without resolving values or changing selection.
78. [x] Identify the consumer inputs affected by an output in `graph --impact`.
        Include downstream links but distinguish a readiness gate from reading a
        value. Keep unrelated exports out of filtered results.
79. [x] Let `graph --why ID --from-output NAME` identify which selected roots
        depend on that export. Share readiness and binding rules with impact
        inspection without expanding the selection.
80. [x] Let gateways require a declared public website root. Distinguish a
        public base policy from a bare URL, keep separately protected mounts
        valid and preserve named whole-site requirements.
81. [x] Derive grants for multiple consumers from one named registry listener.
        Check each caller independently and keep deployment identity separate
        from the service name. Reuse the existing grant shape.
82. [x] Carry a separate edge-auth caller through ingress declarations for
        protected proxies, routes and OAuth callbacks. Check the auth listener
        independently of the application and keep the local default.
83. [x] Let S3 consumers require a transport scheme on their own grant. Reject
        mismatches without rewriting endpoints or changing existing private HTTP
        declarations.
84. [x] Show affected service and resource selectors in `graph --impact`. Use
        the downstream targets' scopes and honor output filters without
        selecting consumers for deployment.
85. [x] Explain unavailable generation comparisons in saved-status plans.
        Distinguish a missing host row, a reported unavailable host and a
        missing persistent profile without echoing report diagnostics.
86. [x] Map a Terraform state label and native address back to the scoped
        resource for impact inspection. Reuse validated ownership, keep native
        addresses outside v1 and select only whole targets.
87. [x] Show direct consumers of each bound resource, including external
        resources without a target. Distinguish actual binding declarations from
        unused grants and whole-target graph impact.
88. [x] Carry an optional device class from registry AI listeners into the
        existing device URL groups. Preserve per-listener admission, model
        groups, endpoint order and defaults for unlabelled listeners.
89. [x] Let an admitted registry listener name its inference instance. Pass the
        resolved endpoint to existing catalog-based role selection without
        rebuilding URLs or weakening model admission.
90. [x] Join native inference URLs to `/v1` consistently. Preserve explicit
        native paths and avoid a double slash in consumer URLs when a base ends
        in `/`.
91. [x] Let protected aliases request HTTPS to the admitted upstream listener.
        Use each alias's domain for the Host header and TLS name. Keep the fixed
        edge policy, HTTP default and listener selection independent.
92. [x] Show the source CIDR for one admitted caller of a named listener. Share
        placement and Podman handling with the listener-wide CIDR lists, without
        inferring caller identity from a shared address.
93. [x] Explain declared Terraform readiness gates on dependency paths in
        `graph --why` and `graph --impact`. Distinguish a gate from a typed
        input, honor output filters and report no live values.
94. [x] Explain profile drift in saved-status plans. When running and persistent
        generations differ, show which matches the desired system, if either.
        Keep change classification and blockers unchanged.
95. [x] Let an application require a specific database and role on a PostgreSQL
        binding. Reject a mismatched grant without constraining placement or
        changing the allocation, listener or server policy.
96. [x] Derive PostgreSQL connect grants for multiple targets from one database
        and listener-bound allocation. Resolve each service and role separately
        while keeping deployment identity and policy explicit.
97. [x] Let a consumer require a grant's declared identity and policy together.
        Compare the target's own grant for the requested operation,
        independently of website access policy or provider settings.
98. [x] Support separate grant requirements on HTTPS route and public CNAME
        bindings through the gateway helpers. Keep route, whole-site access and
        DNS publication policies independent.
99. [x] Map each exclusive claim to its consuming target and binding name for
        inspection. Reuse resolved bindings and retain cross-zone CNAME
        exclusivity without changing the exported graph.
100. [x] Name the competing bindings when exclusive claims collide. Cover exact
         claims and public aliases across zones without exposing grant details
         or changing which declarations are admitted.
101. [x] Identify competing Terraform targets for a shared state label and
         competing resources for a native address within that state. Keep
         address comparison local to each state.
102. [x] Show which targets on a `graph --why` dependency path are check-only
         imports. Use the current selection, honor output filters and omit
         unrelated imports.
103. [x] Name both targets when a manifest or flake projection declares two
         owners for a state, service or resource. Keep state identities private
         and service and resource names scoped.
104. [x] Summarize the required hosts blocking a saved-status plan in text and
         JSON. Distinguish their own blockers from downstream targets waiting on
         dependencies. Preserve per-target comparisons and exit behavior.
105. [x] Provide an IPv6-safe S3 endpoint URL on resolved bucket bindings.
         Derive it from the granted scheme, host and port. Keep bucket, prefix
         and credentials out of the URL and the graph.
106. [x] Let backup clients require the offered S3 bucket and region together.
         Reject a different destination under the same logical resource name
         without changing grants, endpoints or graph selection.
107. [x] Trace a nested Incus memory budget to its backing guest, parent
         controller and physical host. Identify the guest in budget errors
         without changing the charges or inferring placement from SSH.
108. [x] Reject the same IPv6 address written differently on mirrored Incus
         fabric attachments. Preserve the declared spelling for inventory and
         machine settings and keep ownership local to the fabric.
109. [x] Force IPv6 parsing during Incus fabric policy validation. Reject
         malformed IPv6 addresses and prefixes through the existing policy
         assertions rather than accepting a lazy parser result.
110. [x] Reject explicit forwarding addresses from a disabled family in an Incus
         fabric policy. Keep addressless rules and enabled-family projections
         unchanged.
111. [x] Reject unknown fields in Incus forwarding rules so a misspelled address
         selector cannot silently widen a grant. Identify the offending fields.
112. [x] Distinguish explicit `requires` links from typed inputs in
         `graph --why` and `--impact`. Show both reasons when they share a link
         and respect output filters and readiness gates.
113. [x] Let website backends use a resolved private listener binding without
         repeating registry selection. Retain the publisher's HTTP and access
         settings. A public route grant is not a private connection grant.
114. [x] Show which declared grants have no matching direct binding. Group by
         resource and operation, naming only consumers. Do not infer live use,
         change grants or add grant data to the execution graph.
115. [x] Trace a public hostname from its DNS binding through the same gateway
         to the HTTPS origin. Report only connected declarations. Do not infer a
         route from an alias or change claim admission.
116. [x] Show which required hosts block each selected root in a saved-status
         plan. Trace through intermediate packages and Terraform targets, keep
         direct waiting links and exclude ordering-only paths.
117. [x] Let HTTP and stream service proxies use a resolved private listener
         binding as their upstream. Preserve listener and TLS settings, reject
         competing endpoint choices and keep edge authentication independent.
118. [x] Resolve private inference API aliases from deployment listener bindings
         without a registry lookup. Keep API transport and model metadata local
         to the alias and out of the deployment graph.
119. [x] Explain which access rules a selected Incus router projects. Trace
         concrete segments back to logical grants and distinguish same-fabric
         traffic from missing attachments without changing policy inputs.
120. [x] Compare projected Incus assignments with evaluated manager declarations
         by controller, project and instance. Show missing, extra and changed
         assignments without inspecting live controllers.
121. [x] Show which projected Incus guests each concrete fabric grant covers.
         Match both role and subnet selectors, including reserved endpoints,
         without treating a grant as a verified route.
122. [x] Let nginx use a resolved private listener for edge auth requests and
         OAuth2 callbacks. Allow each logout hop to bind its own upstream. Keep
         application admission and public redirects independent.
123. [x] Show which prerequisites hold up selected roots in local cold plans and
         stopped runs. Trace waiting links to the original outcomes, not
         ordering edges or work skipped only because execution stopped.
124. [x] Trace an admitted service connection to matching fabric grants by
         placement, protocol and listener port. Distinguish registry admission
         from declared network access without claiming reachability.
125. [x] Compose a NixOS nginx gateway from a resolved HTTPS route and an
         independently admitted registry caller. Require the same private
         listener and use the claimed public name for the vhost, Host and SNI.
126. [x] Let listener owners require a matching fabric grant for cross-fabric
         clients when resolving deployment grants. Keep registry admission
         mandatory, same-fabric calls local and the existing grant shape intact.
127. [x] Break down multi-producer graph impact by root. Show overlap through
         another selected producer without changing the combined consumer view
         or treating ordering as impact.
128. [x] Explain which direct predecessors set each wave in graph and flake plan
         details. Distinguish hard dependencies from ordering alone without
         changing the schedule or selection.
129. [x] Compose an edge-protected HTTPS gateway and OAuth2 callback on the
         claimed host. Keep the auth listener independent of the admitted
         origin, preserving upstream TLS verification.
130. [x] Show fabric access for every admitted caller of one named listener.
         Identify missing cross-fabric grants without treating local calls as
         missing or claiming reachability.
131. [x] Show which listener calls a selected Incus router plan covers.
         Distinguish projected rules, missing attachments, absent grants and
         same-fabric calls without changing firewall inputs.
132. [x] Identify unpaired public DNS and HTTPS declarations by hostname and
         owner. Distinguish one-sided declarations from different gateways
         without rejecting intentional aliases or external DNS.
133. [x] Show which saved NixOS generation differences affect each selected root
         in flake previews. Distinguish changes from profile drift and keep both
         separate from blockers and execution authority.
134. [x] Compare PostgreSQL listener admission with provisioned database roles
         by caller. Preserve service names across shared addresses without
         changing client grants, HBA or server policy.
135. [x] Show which verbs a bound S3 grant offers beyond those requested by the
         consumer. Combine all bindings for the same resource, operation and
         consumer without widening permissions or inferring live use.
136. [x] Compose narrow Incus forwarding rules for one admitted listener. Use
         only assigned caller and service addresses and the requested protocol
         and port. Reject missing grants or attachments; skip local calls.
137. [x] Show which check-only prerequisites each selected root relies on in
         graph and flake plan details. Follow hard dependencies across scopes
         without changing selection or granting write access.
138. [x] Derive narrow Incus forwarding rules from named ingress calls. Keep
         HTTP, stream and edge authentication callers distinct. Require each
         crossing's grant and attachments without opening the whole listener.
139. [x] Compose nginx stream proxies from normalized ingress declarations.
         Preserve named upstream admission, TCP SNI groups and port-only UDP
         routing through the existing composer and renderer.
140. [x] Let stream ingress listen on a public port distinct from the private
         service port. Keep admission and fabric rules tied to the named
         upstream; use the public port for nginx and port mappings.
141. [x] Compose protected service aliases into nginx vhosts. Resolve the
         application and OAuth2 callers independently and preserve each alias's
         Host, HTTPS verification and edge policy.
142. [x] Support port-only TCP ingress for server-first protocols and an
         explicit fallback on shared SNI listeners. Reject ambiguous fallback
         routes without changing existing named-only or UDP routing.
143. [x] Preview router coverage for a set of named ingress calls. Identify all
         missing grants and attachments before projecting strict rules, without
         widening the selection to whole listeners.
144. [x] Project PostgreSQL calls for router planning and forwarding from bound
         allocations. Include only services with both listener admission and a
         provisioned database role, without exposing SQL identities.
145. [x] Trace several changed outputs of one producer together in graph `--why`
         and `--impact`. Keep direct input matches distinct from readiness gates
         and downstream hard dependencies.
146. [x] Derive listener-side firewall sources from named calls. Group the
         admitted callers' source CIDRs by private listener, protocol and
         address family without including unrelated services.
147. [x] Compose deployment listener grants and named network calls from the
         same explicit callers. Keep admission and optional fabric checks shared
         without passing deployment identities into routing.
148. [x] Plan named calls across several Incus routers on one fabric contract.
         Project narrow forwarding rules only for unambiguous crossings. Report
         missing or competing attachments without choosing a live route.
149. [x] Inspect all targets declaring a provider label across stacks. Support
         repeatable exact labels in `graph` and its traces only, without grants
         or execution changes.
150. [x] Compose nginx redirect vhosts from normalized HTTP declarations.
         Resolve the destination service's public HTTPS name and path, preserve
         status and query strings, and keep private listeners out of redirects.
151. [x] Compose declared static files into package-bound nginx sites. Reuse the
         static site renderer and read-only mounts for root hostnames and routes
         under other domain groups.
152. [x] Split static mounts by their route hostnames independently of the
         site's root hosts. Keep the same content and access policy in both
         ingress partitions without publishing a root on a route-only host.
153. [x] Protect a declared static site and its mounts with a named OAuth2
         caller. Use the admitted listener for nginx and include the call in
         ingress network planning without inventing an application backend.
154. [x] Inspect all stacks' declared roots together in `graph` and its traces.
         Keep project defaults, unselected targets and execution grants out of
         this explicit selection.
155. [x] Show which selected roots need each prerequisite in graph and flake
         plan details. Follow hard dependencies across stacks, not ordering
         edges. Keep this separate from the full downstream impact trace.
156. [x] Export the selected graph as Graphviz DOT for dependency review.
         Distinguish roots, imports, hard dependencies and ordering-only links
         without exporting connection values or invoking a renderer.
157. [x] Serve declared static files under existing domain paths without a
         separate root hostname. Keep optional sign-in and the read-only mount
         on those paths without publishing a standalone site.
158. [x] Preserve distinct static mounts when path or hostname punctuation would
         give them the same nginx route key or rate-limit zone. Keep identity
         stable across hostname splits.
159. [x] Serve an existing static package output as a declared site instead of
         copying inline text files. Reuse root and route hosting, sign-in and
         the read-only volume without repackaging the bundle.
160. [x] Support a custom index and single-page app fallback on declared static
         sites. Keep mounted navigation under its own prefix and preserve access
         checks on assets and fallback pages.
161. [x] Inspect all targets in selected categories across stacks with
         `graph --category`. Keep labels separate from grants and execution.
162. [x] Export `graph --why` and `--impact` traces as DOT. Show only the
         relevant hard links, including links between selected producers.
         Respect output filters without changing text or JSON traces.
163. [x] Require sign-in on an individual declared static mount. Admit the
         OAuth2 caller, project its service call and keep the callback on the
         serving host. Never weaken or override site-wide protection.
164. [x] Compose a normalized HTTP service route directly with nginx. Keep
         application and OAuth2 callers independent, apply the route policy and
         reject unsupported overrides rather than dropping them.
165. [x] Compose declared whole-host service proxies with the same HTTP policy
         as path routes. Preserve logging switches and same-host root redirects.
         Keep the fixed protected-alias profile separate.
166. [x] Compose one nginx ingress model from normalized stack declarations.
         Reuse the HTTP, static, redirect and stream adapters. Keep the model
         usable for hostname splits and reject unsupported entries.
167. [x] Stream requests and responses independently on declared HTTP proxies
         and routes. Resolve named upload and OAuth2 body limits so the auth
         subrequest doesn't inadvertently block allowed uploads.
168. [x] Apply named read/send timeouts and response header buffer sizes to
         declared proxies and routes. Keep streaming and authentication
         independent of upstream timing.
169. [x] Support verified HTTPS upstreams on declared service routes. Use the
         route hostname for Host and TLS, keeping the admitted listener and
         OAuth2 caller independent.
170. [x] Expose a single service endpoint without routing its descendants.
         Compose a declared exact match on the route's literal path, leaving
         other paths with the host proxy.
171. [x] Rewrite upstream redirects on declared service proxies and routes.
         Resolve structured URL and path sources to fixed destinations or
         preserve the path when moving to another origin.
172. [x] Send a proxy's root requests to a named destination on another host
         without moving the rest of the service. Keep the incoming query and
         reject direct root loops.
173. [x] Explain the links in DOT deployment diagrams. Show which inputs use
         which outputs, explicit requirements and readiness gates. Keep
         output-filtered traces scoped and never show resolved values.
174. [x] Identify downstream project and stack roots in `graph --impact`. Report
         affected entry points even when one producer depends on another.
         Respect output filters and keep selection unchanged.
175. [x] Choose a router explicitly for a directed fabric crossing when several
         routers attach both sides. Keep every candidate visible and require
         both attachment and a grant before generating rules.
176. [x] Project managed policy inputs per router from named calls. Keep
         attachment settings and quarantine defaults, replacing broad grants
         with only the assigned calls. Block partial projections.
177. [x] Show which named calls match each expanded fabric grant and which TCP
         and UDP ports they leave unmatched. Keep the review available before
         route selection succeeds.
178. [x] Render nftables input rules for one service from admitted named calls.
         Keep the private port, protocol and source CIDR together, including
         local container callers.
179. [x] Group listener rules by destination fabric and host in `routeCalls`.
         Include same-fabric calls and co-located services. Require complete
         crossing assignments before exposing any host's rules.
180. [x] Break down `graph --impact` by output when comparing several changed
         exports. Show each export's downstream targets alongside the combined
         trace, distinguishing typed reads from readiness gates.
181. [x] Show which selected roots need each export in a multi-output
         `graph --why` trace. Keep unused exports visible and exclude
         ordering-only paths and the producer itself.
182. [x] Trace planned network calls back to the ingress declarations that need
         them. Include every matching application and edge-auth caller path
         without copying configuration into the plan.
183. [x] Support verified HTTPS upstreams on declared whole-host service
         proxies. Reuse the route's domain and CA rules, retaining listener
         admission, proxy policy and protected alias behavior.
184. [x] Mount a service at a different public path from its upstream. Let
         prefix routes replace their mount with a literal upstream path or strip
         it entirely. Keep exact matches and auth callbacks separate.
185. [x] Select named connect and idle timeouts for declared TCP listeners.
         Shared SNI proxies and their fallback must agree on one effective
         listener policy. Keep UDP separate.
186. [x] Require the primary move host and all additional deployment hosts.
         Refuse optional or skipped activation on required hosts in Bash and
         native execution. Keep build-only selection independent.

Reuse existing scenarios; run combined affected checks after related changes.
Keep [decisions to revisit](README.md#decisions-to-revisit) with the design.

## Remaining qualification

- [ ] Two-host rehearsal with real connection loss on approved isolated targets.
      Check writer settlement, external fencing and dependent admission. Do not
      replay a switch or infer rollback authority from a disconnect.
- [ ] M0: compare actual controller, instance, capacity and fabric assignments
      with the owner's approval. Read-only; no placement changes.
- [ ] R0: confirm Worker/R2 owners, routes and state addresses with the consumer
      owner. A no-change plan needs backend access. Do not apply or migrate
      state.
- [ ] M3–M4: compare physical route ownership and check both families on
      authorized isolated controllers, including denied flows and rollback.
- [ ] R3: qualify backup, retention and verified restore with the owning
      application before changing a bucket, adapter or credential.
- [ ] End-to-end installed native admission and recovery on approved isolated
      Linux. Verify restricted SSH, boot sync, CI delivery and a successful move
      with the same reviewed CLI, agent and Nixbot. Preflight and stubbed
      transport do not qualify these callers or authorize Bash cutover.
- [ ] Hosted Z consumer qualification before adoption. The NATS exporter stays
      in Z. No consumer pin or service transfer in this batch.

## Tests and verification

- [x] `pvl-a1`, `c306e28`: `nix build --no-link .#az-cli .#az-agent .#nixbot`
      passed. The packaged worker returned `ready` for Nix 2.34.9 as an ordinary
      user with a root-owned store. All three
      [installed-host tests](../../../README.md#develop-on-x86_64-linux) passed
      with locked, Nix-vendored Cargo inputs. No submission or import.
- [x] Networkless recovery at `c306e28`: 28 focused tests passed, including five
      `fleet_native_runtime` cases using the packaged `bin/az` with stub SSH.
      Lost preparation, promotion and health replies did not replay a switch or
      release an unverified lease. A saved unknown writer blocked `web` on `db`
      despite matching generations. No real disconnect or fence.
- [x] `c306e28` plus the Bash framing fix: `bash -n`, ShellCheck (errors) and
      eight Nix checks passed, including publication and 366 helper tests. Bash
      now matches native refusal of extra frame arguments and multiline simple
      commands. File-only sync advanced the remote-tracking ref without moving
      HEAD. Both CI strategies forwarded the requested SHA and required host to
      stub SSH. With stubbed `runuser`, the packaged agent reached the managed
      launcher, which refused a skipped primary before transport. A separate
      exit 255 stayed unconfirmed in CLI show/list; no redispatch.
- [x] At `a691774`, four native request tests and the ABI 4 filesystem preflight
      passed in a networkless namespace without the checkout or Nix daemon. The
      matching adapter was present, but not the packaged CLI, agent or Nixbot.
      Installed acceptance remains open.
- [x] Foundation integration with `4a4b778`: 83 filtered offline Rust tests and
      two networkless Bash helper tests passed. A move refused a skipped primary
      even with runnable dependencies. Required deployments refused non-strict
      policy; build coverage stayed independent. Clippy, formatting, Nix lint,
      ShellCheck (errors), Ruff on release sources and Actionlint passed.
      Evaluated 22 selected Nix check derivations offline without IFD. No
      package builds, installed caller tests, release or live qualification.
- [x] Offline PostgreSQL compiler, deployment binding, component and extraction
      evaluations and Nix lint passed. Co-located services kept separate roles
      and TCP calls. SQL-only and listener-only callers appeared in review but
      not routing. Client lookup required both admissions. Invalid overrides,
      grants and roles failed. No build or live database access.
- [x] Offline graph tests, CLI Clippy and rustfmt passed. Conflicts named both
      owners without state identities. Details showed scoped imports and tied
      wave setters (`hard` vs `after`), not earlier prerequisites. Cycle reports
      excluded blocked consumers. In a combined impact trace, both the site and
      worker depended on readiness but only the site read the address. With just
      the worker and producer selected, `--why` listed the worker for readiness
      and no roots for address. Impact counted the downstream producer as an
      affected project root and reported the worker's stack root for readiness
      alone. Details attributed shared prerequisites to both roots and listed
      imports separately. Neither followed ordering links or counted a root as
      its own prerequisite. Nix-only previews kept host references unresolved
      and rejected NixOS exports. Saved status attributed a database change and
      local profile drift to the web root without blocking it or including an
      ordering-only root. Cold plans and stopped runs traced blockers through
      dependencies, not ordering or unrelated skipped work. Synthetic Nix
      evaluation accepted default and named outputs but rejected foreign or
      switched paths. Provider and category selection included unbound targets
      across stacks once, even for overlapping categories. Unknown labels, mixed
      selectors and grants failed. All-stack inspection traced a shared
      prerequisite to both roots and rejected an empty union despite project
      defaults. DOT distinguished imports and ordering links, grouping bindings,
      requirements and gates on one arrow per pair. Traces kept overlapping and
      isolated producers and omitted unrelated reasons for address-only and
      readiness-only filters. No package build, CLI, Graphviz or provider
      invocation.
- [x] Offline `extraction`, `deployment-bindings` and Nix lint passed. A
      matching bucket grant requirement preserved the graph; either a different
      identity or policy failed. Routing and DNS rejected mismatched grants
      independently. Gateways saw all published mounts, none for a URL. A public
      root requirement accepted a protected mount but rejected a bare URL or
      protected root. Mount requirements matched exact keys, modes and effective
      policies. A public mount requirement rejected a protected mount.
      Unrequested mounts could not weaken site protection. A gateway requiring a
      listener rejected a route grant without one. Private grants kept bare IPv6
      outside v1 and preserved SSH. A website backend used the bound IPv6
      listener, retained origin and policy, and rejected a public route grant.
      S3 URLs used the granted IPv4 or bracketed IPv6 endpoint. Requiring the
      offered bucket and region preserved the graph and narrower prefix; either
      mismatch failed. Only `delete` went unrequested across two prefixes; fully
      requested grants were omitted. Protected aliases kept the admitted port
      and used their own domains for HTTPS. Invalid protocols, addresses,
      missing grants and policy overrides failed. State and address resolved the
      Worker and R2 resource names without changing the graph or reading live
      state. Conflicts named the targets or resources. Repeating an address
      within one resource failed; reuse in a different state passed. Direct
      consumers included the external zone binding and all DNS aliases. Unbound
      grants identified the unused website route, database client and a second
      operation on the same external zone. Claim lookup identified the edge
      route and the delegated zone's DNS binding. Public routes traced NixOS and
      Terraform gateways. Unpaired routes distinguished aliases, external DNS
      and a mismatched gateway. Graph-only reads named both bindings on exact
      claim and cross-zone CNAME conflicts. The nginx gateway kept one public
      name and rejected a denied caller, a different admitted port and a route
      without a private listener. The protected vhost rendered OAuth2 on a
      separate IPv6 listener and kept HTTPS verification for the application. No
      live traffic.
- [x] Offline service-client, AI projection, inference and module, extraction
      and component-boundary evaluation and Nix lint passed. Website, HTTP and
      stream clients used admitted upstreams. HTTPS and TCP proxies used the
      same bound IPv6 listener. HTTPS kept its public port and TLS name and
      rejected competing upstreams and a route grant. A bound logout hop kept
      its public redirect. Registry and AI clients used the Podman host or
      bracketed IPv6. Instance proxies and routes both bracketed the IPv6
      default host. Offline binding evaluation passed: auth requests and
      callbacks shared the selected IPv6 listener independently of the IPv4
      application and rejected overrides. A denied caller could obtain neither a
      private URL nor a source CIDR. Single-caller lookups matched Podman and
      IPv6 sources. Shared listener grants resolved distinct Podman and native
      endpoints and rejected denied clients and endpoint overrides. Access to
      the default listener did not authorize the GPU port, device or model IDs.
      A bound listener produced native and OpenAI HTTPS URLs over IPv6 without a
      registry. A route grant failed even on a model ID lookup. Device and model
      groups kept HTTPS over IPv6 and endpoint order. Catalog selection used the
      named listener's HTTPS URL and admitted model alias. Consumers kept
      `/prefix/` natively and derived `/prefix/v1` for OpenAI. Mixed host and
      Podman sources split by family; IPv4-only lookup rejected the mix. Named
      calls kept native TCP out of UDP on the same private port. Mail input
      rules kept the IPv6 Podman subnet and excluded the OAuth listener. A
      service with no incoming calls got no rules. Ingress declarations kept
      application and OAuth callers separate. Call paths distinguished UDP from
      both TCP aliases and identified the protected static mount. Unrelated
      calls had no paths. Declarations rejected denied listeners, role
      overrides, unused auth callers and callback routes with an application
      client. The combined projection kept streams in `rest` and rejected
      callback routes and duplicate upstream keys. TCP listened and mapped on
      587 with SNI, keeping upstream 10026. UDP defaulted to 10026. Dedicated
      TCP skipped preread; shared SNI used one fallback and rejected two. TCP
      rendered 5s connect and 2m idle limits. A conflicting fallback and a TCP
      profile on UDP both failed. Protected aliases rendered their own Host and
      verified TLS name; the HTTP alias used a separate OAuth2 caller. The mail
      proxy and inbox route shared port 8443 and rendered HTTPS with Host and
      certificate verification for the mail name. The inbox mapped `/inbox/` to
      `/v2/` and rendered a 307 preserving the query on the bare mount. The
      proxy streamed uploads with a 30s timeout. The route kept an 8k header
      buffer and 90s read/10s send timeouts. Both kept private cache headers
      with logs off and shared a 16m IPv6 OAuth2 check for 2m and 16m uploads.
      Same-host and cross-host root redirects kept queries and a self-redirect
      failed. Rendered rules kept paths on legacy URLs and sent root-relative
      redirects to a fixed URL. Public `/status/` kept only the app listener and
      rendered no subtree match.
- [x] The same evaluation split static roots and mounts with distinct callback
      hosts, preserving `/help.v1/` and `/help_v1/`, read-only volume and store
      context. Mount-only sign-in left siblings public. Denied callers, mixed
      policies and duplicate authenticated mounts failed. SPA fallback used
      `/start.html` and `/help/start.html`, with 404 for missing assets. No
      build or live traffic.
- [x] Brokered rollback: 61 focused offline tests, CLI Clippy and workspace
      rustfmt passed. The mixed service move sent no route before the receipt;
      resume ran the retained retry and the route-only sibling in reverse wave
      order. Inconsistent evidence or writer history blocked resume. Trusted
      adoption preserved pending work. Synthetic agents only.
- [x] Published rollback: 58 focused offline tests, CLI Clippy and workspace
      rustfmt passed. Two attempts against a missing receipt barrier retained
      the late writer without adopting a job or changing the rollback. Direct
      and synthetic Nix holds accepted the original source and fresh target,
      rejected stale leases and retained the rotated lease on retry. No real
      publication, Nix deployment or live hosts.
- [x] Rollback resume: 54 focused offline tests, CLI Clippy and workspace
      rustfmt passed. A synthetic late target success preserved a child-only
      hold failure and the projected source job. A second check retained the
      newer retry without another adoption event. Reconciling after rollback
      left both the terminal phase and saved record unchanged.
- [x] Prior cutover: 45 focused offline tests, CLI Clippy and workspace rustfmt
      passed. With two synthetic targets, one absent job could not hide a
      running or successful peer. Transport loss, an inconsistent job list, a
      malformed reply and a held release blocked adoption without changing the
      journal. All-absent, same-direction resume and full success passed.
- [x] Retained stops: 39 focused offline tests passed. With the same successful
      job and inactive result, missing, any, active and unknown expectations
      blocked rollback evidence. An inactive expectation produced a valid
      rollback receipt. CLI Clippy lost its incremental cache mid-run, then
      passed without incremental caching. Workspace rustfmt passed. No live
      agents.
- [x] Broker preflight: 35 focused offline tests, CLI Clippy and workspace
      rustfmt passed. Reverse copy and verification used the target alias,
      swapped roots and one pin check per peer. Verify requested no copy.
      Rollback before activation needed no broker. Resumed steps already
      completed or overridden made no probes. No live agents.
- [x] Route admission: 22 focused offline tests, CLI Clippy and workspace
      rustfmt passed. A proxy checked the target alias and rejected a missing
      profile on an explicit override. Setup and rollback selected distinct
      Incus resources on one stub controller. Projected and local Nixbot routes
      passed without live hosts.
- [x] Job intent and replies: 14 focused offline agent and CLI tests passed.
      Wrong resource, operation or expected state blocked submission. Unknown
      policy fields survived submission. Polling recovered from a dropped reply
      but rejected success for a changed operation with the same IDs. Broker,
      Nixbot and typed instance fixtures, both crates’ Clippy checks and
      workspace rustfmt passed. No live agents.
- [x] Reviewed retry: ten focused tests passed, including refusal of missing
      rollback decision evidence, mismatched commands and child actions. A
      reviewed preparation left cutover pending. The initial runtime check
      exposed a mock SSH exit racing the request. After the stubs read the
      request before replying, CLI tests, Clippy, controller and publication
      passed together offline.
- [x] CLI tests, Clippy, controller, publication and rustfmt passed. Reverse
      transfer recovery reached the configured broker. Stale job and child IDs
      were rejected. A matching unconfirmed job still required operator review.
- [x] Fabric contract, service endpoints, stack assembly, component boundaries
      and external stack and runtime passed. The same guest declaration followed
      a role from the base fabric to another manager. Mirrored attachments
      required an explicit target. Shared IPv4 or equivalent IPv6 failed even
      when the other family differed. Distinct fabrics kept the declared
      spelling. Offline fabric, component, deployment binding and extraction
      evaluations passed. IPv6-only stacks selected IPv6 for both services and
      inventory and rejected explicit IPv4 choices. Malformed IPv6 failed policy
      assertions for interface and routed subnets, preserved prefixes and
      forwarding rules. Disabled-family addresses failed routed and interface
      policy checks. Interface rules still rendered with omitted or enabled
      addresses. A misspelled destination was named and neither family rendered
      the invalid grant. Offline fabric, component and extraction evaluations
      passed. The router plan traced both families to one grant and identified
      the missing east attachment when narrowed. Guest coverage distinguished
      the role's reservation from both guests covered by the subnet grant.
      Service traces matched role and subnet grants and rejected a denied
      caller. Two target grants produced one named call. Reading only calls
      still rejected an ungranted UDP crossing. Attaching the cold fabric
      projected TCP; the local caller needed no grant. Listener-only rules
      narrowed a subnet grant to the SSH address pair in both families and
      rejected incomplete crossings. Ingress kept mail and OAuth2 callers
      separate. Named calls excluded other clients, collapsed duplicate rules
      and rejected denied access. Both candidates stayed visible for `app-cold`
      to `east`; only the selected mirror got rules. Its policy rendered the TCP
      443 address pair. Idle routers kept no broad grants. The `east.app` rules
      admitted local and standby HTTPS; only `app-cold.spare-app` got SSH. An
      unresolved crossing blocked router and listener inputs but not grant
      review. Repeated TCP calls matched once and left UDP on the same port
      unmatched. Offline fabric, service, binding, component and extraction
      evaluations and Nix lint passed.
- [x] Offline component and extraction evaluations passed. The Incus comparison
      distinguished a missing guest, a state change and extra declarations on
      another controller.
- [x] Memory budgets: component boundaries, stack assembly, deployment bindings
      and external stack and repo passed. The physical budget listed both
      stopped guests by assignment name. Only the nested budget charged the
      child. Offline component and extraction checks passed; the nested budget
      traced to `web` on `controller-a` and `metal`. An oversized allocation
      named the controller, guest and child. Excessive reserve, soft limit,
      cycle and byte overflow failed.

### Moves and recovery after `a68c8b7`

- [x] Offline CLI and agent tests and Clippy, generation, controller and Nixbot
      module passed. An interrupted deployment retained its progress across
      store reopen; neither daemon restart nor job retry reran it. A reopened
      journal blocked automatic replacement but accepted an explicit new
      attempt. Module checks retained the standard lock with a custom guard.
- [x] Component boundaries, fabric contract, stack assembly, deployment bindings
      and external consumer passed. Covered different guest and instance names,
      segmented role addresses, access and Terraform ownership. Service-client
      endpoints passed. Incus policy rendered both families for an explicit
      subnet grant and denied an unused segment. No live routing or backend
      plans.
- [x] The fixture resolved a registry-authorized Garage endpoint and preserved
      the backup repository path. Offline evaluation accepted a matching scheme
      and child prefix without changing v1. It rejected HTTPS on an HTTP grant,
      non-S3 constraints, out-of-scope prefixes and missing delete permission.
      Nix lint and extraction evaluation passed. Earlier CLI coverage selected
      the storage host without adding a NixOS input. No storage operations.
- [x] In a networkless namespace the packaged agent retained exit 255 from the
      synthetic deployment child. Identical submission did not rerun it; retry
      was refused. Packaged CLI show and list flagged the unconfirmed outcome.
      This was a simulated lost reply, not a real remote switch.
- [x] Integrated publication, package contracts, extraction and external
      runtime, services and stack checks passed. The publication sandbox
      correctly refused native admission. Alejandra, deadnix, Statix, workspace
      rustfmt, Markdown formatting and `git diff --check` passed.
- [x] All eight offline package checks passed, including CLI and agent tests and
      Clippy. Packaged worker, adapter and standalone checks passed.
- [x] Old jobs stayed readable. Reconciliation rejected a wildcard move and ran
      a valid one once. Automated moves rejected dry runs. Bash and Rust both
      refused to skip a required host. Restricted CI built the requested commit
      after the mirror advanced.
- [x] Failed systemd queries, queued jobs and malformed receipts blocked
      recovery. After a simulated lost veto-review reply, status allowed fresh
      admission only. No switch replay.
- [x] Cold acquisition and a CLI/agent upgrade without a public cache matched
      the products and full CI request with zero builds. Missing or untrusted
      CLI outputs stopped dispatch. Local only; no installed caller switch.

### Managed resume after `63c95ec`

- [x] Reproduced false verification of a changed candidate and a partial health
      response in JSON. After the fix, 24 focused Cargo tests passed in a
      networkless namespace. The stubbed SSH peer dropped replies during
      preparation, promotion and health. A fresh resume verified the completed
      switch without repeating promotion. Interrupted preparation required a
      fresh admission. Changed preimages and regressing checkpoints were
      rejected. No live transport, target or fence.
- [x] Offline `nix build --no-link`: `az-cli-test` passed 1,248 tests plus two
      nested one-test runs; 0 failed, 3 ignored, 1 filtered at the top level.
      `az-cli-lint`, `az-cli-publication` and `deployment-bindings` passed.
      Verified CLI, standalone and Bash Nixbot outputs. Without Nix or the
      store, the standalone CLI selected the check-only producer and refused an
      activation grant. Installed native admission and release qualification
      remain separate.

### Layout and local graph baseline

Local x86_64-linux checks during implementation through `2247b2f`.

- [x] The isolated registry contains only `lib/default.nix` and the six
      components, without tests, flake assembly or release tooling. All three
      child flakes at root pins matched the root package outputs.
      `child-refs --check` passed.
- [x] `python3 -B -m unittest discover` on a disposable copy: 65 Rust layout,
      mirror and self-flake tests passed. Locked Cargo metadata, Rust
      formatting, Bash syntax, Alejandra and Markdown checks passed.
- [x] Isolated `cargo test --locked -p az-cli --test fleet_binary` graph and
      flake plan filters: 8 passed. A lost apply result and a failed
      verification retained one redacted failure report, stopped consumers and
      did not replay. Cold plans named only missing hard dependencies. Indirect
      producer drift stopped a prepared change before apply.
- [x] `deployment-bindings` initially accepted one alias in two zones. After the
      fix the rejection and distinct-name control passed along with six
      component, fold and external consumer checks.
- [x] `cargo clippy --workspace --locked --all-targets -- -D warnings` passed.
      The packaged CLI and standalone ELF passed isolated OpenTofu 1.11.14
      cold-plan and preflight checks with local, provider-free roots. The ELF
      also selected a service without Nix or the store. No infrastructure apply.

### Recovery and framework checks

- [x] Isolated agent filters: 90 passed. First reproduced a restore during
      `deactivating` (exit 3) and acceptance of a cached activation after
      revocation. Both now fail closed. The original provider recovered, the
      failed replacement remained held, and wipe progress allowed status reads
      but excluded hold changes.
- [x] Evaluated all 99 Linux check derivations offline with IFD disabled.
      Sequential groups with one VM expression at a time kept peak evaluator
      memory below 4 GiB. No VM builds.
- [x] Offline Nix: component boundaries, external runtime and stack, stack
      assembly and deployment bindings passed. Duplicate controller claims
      rejected, including stopped guests. Cross-stack address resolution
      selected a check-only producer and preserved the SSH user and port. The
      bound host initially accepted an extra runtime input; rejection now passes
      in the Nix fold.
- [x] Deployment bindings, external repo and component boundaries passed.
      Synthetic Worker/R2 annotations preserved the unannotated graph, artifact
      input, routing and grants. No live provider or state reads.
- [x] Offline `nix build --no-link`: all 41 selected checks passed, including
      isolated consumers, package and update tests, agent generation, transfers
      and both Clippy checks. The packaged CLI, standalone CLI, agent and Bash
      Nixbot retained their store paths. Rustfmt, Alejandra, deadnix, Statix,
      Markdown and link checks passed.
- [x] Agent sandbox: 524 passed, plus three nested runs; 3 ignored and 41
      filtered. The package layout check passed with the expected sandbox
      refusal, not installed native admission.
- [x] CLI sandbox: 1,246 passed, plus two nested runs; 3 ignored and 1 filtered.
      Includes CI framing, required host coverage, stubbed move and re-execution
      paths and refusal of an unpinned checkout or a second patch. Neither suite
      reported failures. Native exclusions still apply.
- [x] The external consumer first accepted a stripped inspection marker. After
      the guard, downgrade rejection, legacy and opt-out assertions passed. Ten
      offline extraction, component, package and consumer checks passed.
- [x] Passed the public library's combined state and host-address projection to
      the standalone ELF without the store, network or Nix. Selecting the
      service checked its machine provider; an activation grant was refused.

Not run: unrestricted host workspace, full flake check, Terraform binary rerun,
release qualification or live operations.
