# Simmer

**A self-hosted recipe server. Your recipes are plain text files in git, with a web UI made
for cooking and optional AI that turns a web page, a photo or a video into a recipe and
answers questions as you cook.**

![The home screen: recipe cards with pictures, tags and a search box](docs/screenshots/home.jpg)

| | |
|---|---|
| ![A recipe: ingredients with tick boxes, steps with highlighted ingredients, cookware and timers](docs/screenshots/recipe.jpg) | ![Cooking view on a phone: one step at a time, in large type](docs/screenshots/cook-phone.jpg) |
| ![The optional meal plan: a week of recipes, leftovers and notes by day, and a shelf of meals without a day](docs/screenshots/plan.jpg) | ![The optional shopping list on a phone: what to buy, by aisle, with the recipes each line is for](docs/screenshots/shopping-phone.jpg) |

- **Plain text in git.** Each recipe is a [Cooklang](https://cooklang.org) file. Every change
  is a commit, and the collection is yours without an export.
- **Made for the kitchen.** Search, tags, scaling, timers, and a cooking view that shows one
  step at a time on a phone or tablet.
- **Shopping lists, if you want them.** A shared shopping (grocery) list by aisle: add a
  recipe's ingredients or your own lines, amounts of the same food are added up, and staples
  you always have are left out. It can be kept in sync with Home Assistant or a CalDAV list
  app. Off by default.
- **A meal plan, if you want it.** A shared plan of recipes, leftovers and notes by day, a
  shelf for meals without a day, and a shopping list built from the week. Off by default.
- **Open or private.** A kitchen tablet with no login, a family server with accounts, or
  anything between.
- **AI if you want it.** Draft a recipe from a web page, a photo or a video link, and ask
  questions about a recipe, using an endpoint you name. Off by default.
- **Works with AI assistants.** An MCP endpoint lets an assistant search, add and edit
  recipes, read-only or read-write.
- **One small program.** Nothing else to run, and nothing to configure before the first start.

## Your choice

| | Default | Or |
|---|---|---|
| **Run it** | [Docker](docs/INSTALL.md#1-compose) | [Bare metal](docs/INSTALL.md#3-bare-metal-after-a-git-clone-linux) (Linux) |
| **Recipes** | [Local git](docs/OPERATIONS.md#19-recipes-in-a-local-repository): a repository on the server's disk | Any git host: GitHub, GitLab, or your own server |
| **Database** | SQLite | [PostgreSQL](docs/INSTALL.md#1-compose) |
| **AI** | Off | [A local model or a frontier one](docs/MCP.md#ai-features), through any OpenAI-compatible endpoint; [presets](docs/MCP.md#provider-presets) for hosted providers |
| **Shopping lists** | Off | [On in Settings](docs/SETTINGS.md#shopping-shopping-lists), for the accounts you choose; [how they work](docs/SHOPPING_LISTS.md) |
| **Meal plan** | Off | [On in Settings](docs/SETTINGS.md#meal_plan-meal-plan), for the accounts you choose; [how it works](docs/MEAL_PLAN.md) |
| **Access** | Anyone reads, a login to change | [Kiosk with no login, or fully private](docs/ACCESS.md) |

## Quick start

Simmer runs in Docker or directly on Linux as one program. This is release **0.1.0-rc.10**.

**With Docker** (or Podman), with compose, on an amd64 machine:

```bash
mkdir simmer && cd simmer
curl -fsSLO https://raw.githubusercontent.com/kopper42/simmer/v0.1.0-rc.10/deploy/compose/single/compose.yaml
docker compose up -d
docker compose logs simmer | grep 'setup code'
```

**Without Docker**, built from source on Linux. You need Rust 1.100 or newer, a C compiler,
`pkg-config`, the OpenSSL headers and `git`; no root is needed to build or to run it:

```bash
git clone --branch v0.1.0-rc.10 https://github.com/kopper42/simmer.git simmer && cd simmer
cargo build --release          # a few minutes
SIMMER_BIND=127.0.0.1:8080 target/release/simmer
```

The **setup code** is printed in the terminal.
[docs/INSTALL.md](docs/INSTALL.md#3-bare-metal-after-a-git-clone-linux) has the packages to
install and how to run it as a service.

**Then**, either way: open <http://localhost:8080>, enter the setup code, choose an
administrator password, and you are cooking. It is reachable from this computer only until
you say otherwise ([docs/INSTALL.md](docs/INSTALL.md)).

**Installing with an AI assistant?** Give it this repository's address,
<https://github.com/kopper42/simmer>. [docs/AI_INSTALL.md](docs/AI_INSTALL.md) has the exact
steps for Docker and for a build from source.

## Learn more

- [Install](docs/INSTALL.md): Docker, Podman, a NAS, PostgreSQL, behind HTTPS, or from source
- [Configure](docs/README.md#what-you-can-configure): access, login, storage, AI features, MCP, backup
- [All documents](docs/README.md)
- [Status and limits](docs/STATUS.md): version 0.x; what has and has not been tested
- [Contributing](CONTRIBUTING.md) and [security](SECURITY.md)

## Licence

[MIT](LICENSE)
