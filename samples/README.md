# Sample recipes

Twelve recipes that a new Simmer can start with, so there is something to explore before
your own recipes are in. They are built into the program (build.rs embeds this folder, except
this file) and added through the ordinary Import: the tick box "Add the sample recipes" on the
setup screen, or the button of the same name on the Import page. How that works, and how to
remove them again, is in [docs/BACKUP.md](../docs/BACKUP.md#sample-recipes).

Every recipe is tagged `sample`. Two refer to another recipe of the set: Margherita Pizza uses
Pizza Dough, and Skillet Chicken Tacos use Creamy Chipotle Lime Sauce, so keep the file names.

## License

Everything in this folder is dedicated to the public domain under
[CC0 1.0](https://creativecommons.org/publicdomain/zero/1.0/) or is in the public domain
already. Each recipe says so in its `license:` line. You may copy, change and share it without
asking and without credit.

## Recipes

| Recipe | Author | Source |
|---|---|---|
| Apple Crisp | Kopper | |
| Apple Pie | Kopper | |
| Brown Butter Chocolate Chip Cookies | Simmer samples | |
| Creamy Chipotle Lime Sauce | Kopper | |
| Lemon Cheesecake | Simmer samples | |
| Margherita Pizza | Simmer samples | |
| Pizza Dough | based.cooking | <https://based.cooking/pizza-dough/> |
| Potato Leek Soup | Cactar (based.cooking) | <https://based.cooking/potato-leek-soup/> |
| Red Lentil Dahl | Joel Maxuel (based.cooking) | <https://based.cooking/red-lentil-dahl/> |
| Shakshouka | Jakub Korsak (based.cooking) | <https://based.cooking/shakshouka/> |
| Skillet Chicken Tacos | Simmer samples | |
| Sunday Roast Chicken | Simmer samples | |

The based.cooking recipes are public domain, as that site's README states; they were rewritten
in Cooklang for this set.

## Pictures

Each picture is stored as `images/<first two hex digits>/<sha256>.jpg` with a 480 px thumbnail
next to it (`<sha256>.thumb.jpg`), the layout of a Simmer repository, and is named in the
recipe's `image:` line.

| Recipe | Credit |
|---|---|
| Apple Crisp | made by AI through Simmer's picture generation (model Z-Image-Turbo), CC0 |
| Apple Pie | made by AI through Simmer's picture generation (model Z-Image-Turbo), CC0 |
| Brown Butter Chocolate Chip Cookies | made by AI through Simmer's picture generation (model Z-Image-Turbo), CC0 |
| Creamy Chipotle Lime Sauce | made by AI through Simmer's picture generation, CC0 |
| Lemon Cheesecake | made by AI through Simmer's picture generation (model Z-Image-Turbo), CC0 |
| Margherita Pizza | made by AI through Simmer's picture generation (model Z-Image-Turbo), CC0 |
| Pizza Dough | made by AI through Simmer's picture generation (model Z-Image-Turbo), CC0 |
| Potato Leek Soup | from <https://based.cooking/pix/potato-leek-soup.webp>, public domain (based.cooking); converted to JPEG, 1600 px wide |
| Red Lentil Dahl | made by AI through Simmer's picture generation (model Z-Image-Turbo), CC0 |
| Shakshouka | from <https://based.cooking/pix/shakshouka.webp>, public domain (based.cooking); converted to JPEG |
| Skillet Chicken Tacos | made by AI through Simmer's picture generation (model Z-Image-Turbo), CC0 |
| Sunday Roast Chicken | made by AI through Simmer's picture generation (model Z-Image-Turbo), CC0 |

## Tags and categories

`recipe-taxonomy.json` defines every tag and category the recipes use, and two tag groups
for the filter menus of the home screen:

- **Cuisine**: italian, indian, mexican
- **Diet**: vegetarian, vegan, gluten-free

The other tags (baking, brunch, component, cookies, comfort, make-ahead, one-pan, quick, roast,
spicy, sunday, weeknight, sample) are defined without a group. The category says what kind of
dish a recipe is (Breakfast, Soups, Breads, Desserts, ...), so no tag repeats it and there is no
"Course" group: its menu would offer the Category menu's choices a second time. The definitions file holds names only; it has no room for
descriptions.

When you change a file here, run the test `tests/samples.rs`: every recipe must import without
a single recipe warning.
