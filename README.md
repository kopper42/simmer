# Simmer

**A self-hosted recipe server. Your recipes are plain text files in git, with a web UI made
for cooking and an endpoint that lets AI assistants work on the collection.**

![The home screen: recipe cards with pictures, tags and a search box](docs/screenshots/home.jpg)

| | |
|---|---|
| ![A recipe: ingredients with tick boxes, steps with highlighted ingredients, cookware and timers](docs/screenshots/recipe.jpg) | ![Cooking view on a phone: one step at a time, in large type](docs/screenshots/cook-phone.jpg) |

- **Plain text in git.** Each recipe is a [Cooklang](https://cooklang.org) file. Every change
  is a commit, and the collection is yours without an export.
- **Made for the kitchen.** Search, tags, scaling, timers, and a cooking view that shows one
  step at a time on a phone or tablet.
- **Plan the week.** A shared meal plan of recipes, leftovers and notes by day, and a shopping
  list built from it. Off by default.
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
| **Access** | Anyone reads, a login to change | [Kiosk with no login, or fully private](docs/ACCESS.md) |

## Quick start

You need Docker with compose (or Podman) on an amd64 machine. This is release **0.1.0-rc.10**:

```bash
mkdir simmer && cd simmer
curl -fsSLO https://raw.githubusercontent.com/kopper42/simmer/v0.1.0-rc.10/deploy/compose/single/compose.yaml
docker compose up -d
docker compose logs simmer | grep 'setup code'
```

Open <http://localhost:8080>, enter the **setup code** from the log, choose an administrator
password, and you are cooking. It is reachable from this computer only until you say otherwise
([docs/INSTALL.md](docs/INSTALL.md#1-compose)).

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
