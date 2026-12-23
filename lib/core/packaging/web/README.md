# Static root composition

`ab.web.static.compose` combines independently built static package outputs into
one self-contained, immutable document root:

```nix
ab.web.static.compose {
  name = "example-www";
  inputs = [
    {package = homepage;}
    {
      package = docs.static;
      include = ["docs" "assets/docs.js"];
    }
  ];
  requiredPages = ["index.html" "docs/index.html"];
}
```

Input records accept only `package` and optional `include`; unknown keys fail
evaluation rather than exposing extra files. Each input owns its selected
entries at their original relative paths. `include` defaults to `"all"` (all
top-level entries), or takes a non-empty list of canonical relative
file/directory paths. A directory owns its entire subtree; nested files can
share generated parent directories, but overlapping ownership always fails, even
if the overlapping destination does not yet exist. No rename, overwrite or merge
of owned subtrees. Only regular files and real directories are accepted;
symlinks and noncanonical paths are rejected.

Required pages are relative file paths and default to `["index.html"]` (use an
empty list for an asset-only root). Optional `postCompose` is a package-owned
shell hook executed in the same build before final validation. The hook receives
a writable copy at `$out`, including files and directories selected as subtrees.
Additional native build inputs and package metadata can be supplied. Python runs
the copy and validation steps inside the Nix derivation. The finished output
must have no runtime store references. A static web server can use it directly
as its document root.

The final tree is checked for required files, symlinks/special files and local
HTML asset references (script/image/source src and selected link href
relations). Queries and fragments do not affect file selection; decoded paths
may not escape the document root. Ordinary relative references within the root
are allowed. External references are not fetched. This is not a browser crawler:
it does not resolve arbitrary JS, CSS, srcset or base-tag semantics. The
existing core package-contract check exercises this API with neutral fixtures
and the actual build hook.

An individual package can run the same validator on its installed document root.
Pass the root followed by the required page paths. With only the root argument,
it checks the file tree and the local asset links in every HTML document.

```nix
installCheckPhase = ''
  ${ab.web.tools.validateStaticRoot} "$static" index.html early-access/index.html
'';
```

## Externalizing an inline script

`ab.web.tools.externalizeInlineScript` is a build-time executable. Pass it a
static document root and the HTML ID of a classic inline script. It writes the
selected JavaScript to a same-origin file named from its content hash and keeps
the script element in its original position. Pages containing the same bytes
share the file. The tool works in an ordinary install hook or a composed root's
`postCompose`.

```nix
postCompose = ''
  ${ab.web.tools.externalizeInlineScript} "$out" --id startup --require-in index.html
'';
```

The optional prefix defaults to the ID. Supply `--require-in` to assert that a
particular page contains the script. A missing selector fails the build.

## HTTP releases

A website describes its static root, route paths and supported implementations.
`ab.web.release` selects which routes to publish. With only `site`, it returns
the immutable root to serve with nginx.

```nix
let
  scripts = ab.platform.target.cloudflareWorker.scripts {
    pname = "subscribe-worker-scripts";
    site = product;
    entries = {
      d1 = "worker/d1.ts";
      postgres = "worker/postgres.ts";
    };
  };
  site = {
    name = "example";
    static = publicRoot;
    routes = {
      health = {
        path = "/api/health";
        cloudflareWorker = healthModule;
      };
      subscribe = {
        path = "/api/subscribe";
        stores = {
          sqlite = {
            inherit (sqliteApi) migrations;
            bunSqlite = sqliteApi;
            d1 = "${scripts}/d1.js";
          };
          postgres = {
            inherit (subscribeApi) migrations;
            bunPostgres = subscribeApi;
            hyperdrivePostgres = "${scripts}/postgres.js";
          };
        };
      };
    };
  };
in
  ab.web.release {
    site = site;
    target = ab.platform.target.cloudflareWorker;
    publish.health = {};
    publish.subscribe.database = ab.platform.db.d1 {binding = "DATA";};
  }
```

The site owns the SQL schema and each route's exact path. A stateless route
supplies its target entry directly. Storage-backed routes group entries and
schema files by dialect. An unknown route, missing store, incompatible database
or duplicate published path fails evaluation. The default API prefix is `/api/`.
An unpublished path under that prefix returns 404. A site can supply
`apiNotFound.body` and `apiNotFound.headers` for its error response.

`ab.platform.target.bunHttp` returns the selected Bun service executable. Select
one service per listener. The executable serves its own API path. The host can
mount several listeners or rewrite a public path to a service's path. The native
executable exposes its migration source as `api.migrations`. A Worker can
package the same schema without building the native executable.

A database binding describes deployment, not a JavaScript dependency. The
application chooses its driver and owns SQL, migrations and connection policy.
For an offline native build, `bunHttp.executable` accepts an optional
`nodeModules` directory containing the prepared module tree. This input works
with or without `database`. No package is fetched or inferred from the binding.

`ab.platform.target.cloudflareWorker.scripts` takes a Bun product and a map of
entry names to source paths. An entry named `d1` produces `d1.js` in the output.
The target uses the product's source, pinned Bun and locked Wrangler. Use the
optional `preBuild` and `check` hooks for product-specific preparation and
tests. Each entry exports a default object with a `fetch` method. The release
packages the selected entries with the site's assets. Optional
`site.assets.headers` and `site.assets.redirects` files configure the asset
service, along with `htmlHandling` and `notFoundHandling` when needed.

Worker releases start with local fixture IDs. For a local test,
`release.withBindings { vars.SIGNUP_EVENTS = "log"; }` sets public Wrangler
variables and retains the current IDs. For deployment, pass the complete set of
resource bindings to `release.withBindings`, for example
`{ bindings.DATA.id = environment.databaseId; }`. A release with one database
also accepts `release.withBinding { id = environment.databaseId; }`. D1 settings
accept `databaseName`. Assigning bindings reuses the compiled script.

## Website development

Use `ab.build.web` when a site already has an asset build. It attaches the
standard development tools to that build. Use `ab.package.wire` for commands
owned by the site. The Cloudflare site supplies its own built-asset preview and
Wrangler deployment command.

```nix
let
  site = ab.build.web {
    src = ./.;
    build = assets;
    extraDevShellPackages = [pkgs.nix pkgs.wrangler];
  };
in
  ab.package.wire site {
    dev = previewBuiltAssets;
    wrangler-deploy = deployWrangler;
  }
```

Use `ab.web.devTools` directly when a package has its own builder or needs to
compose its tools separately. The Node CLI example selects its lint tasks,
attaches the tools to its npm package, and exports a NixOS module.

```nix
let
  cli = ab.build.node.npm npmArgs;
  tooling = ab.web.devTools {
    src = ./.;
    lintParts = [
      (ab.tasks.node.projectLint pkgs {})
      {
        inputs = [pkgs.nodejs];
        commands = ["node --check index.js"];
      }
    ];
  };
  project = ab.package.wire cli tooling;
in
  ab.package.wire project {nixosModule = ab.nixos.service {};}
```

Both forms provide `devShell`, `fmt`, `lint-fix`, `checks.fmt`, `checks.lint`
and `pkgOps` for operation discovery. Set `enableLint = false` or
`enableLintFix = false` to omit the corresponding check or command. Both accept
an explicit `pkgs` and otherwise use the bound package set. Supply `src` to
`ab.web.devTools`. The integrated `ab.build.web` form can infer it from
`build.src`.

In a standalone core without a bound `projectRoot`, supply a checkout-relative
`projectPath` for commands and operation discovery. For the default formatting
check, bind the repository's `treefmtConfig` when constructing the core, or
supply `fmtCheckParts` that use the project's own formatter.

Use `ab.build.staticWeb { build = assets; devRoot = "public"; }` to serve edits
directly from a checkout. It adds a `dev` app that defaults to serving `site/`
on `127.0.0.1:8080`. The first positional argument overrides the directory for
one run. Set `devRoot`, `devBind` or `devPort` for package-specific defaults.
