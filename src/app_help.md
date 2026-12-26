<!--
The guide to the web UI that the general Ask (POST /api/ask, the Ask button on Home) sends to the
model with every question (src/app_help.rs). Written for the person using the app, not for
developers.

Rules:
- One "## " section per subject. A section is sent only when what it describes is on: a line
  `<!-- needs: key, key -->` right under the heading names the conditions (all must hold). The keys
  are listed in src/app_help.rs (`Switches`). A section without that line is always sent.
- Name buttons and menus by the words the UI shows. Do not describe what an administrator cannot
  change from the UI as if a user could. Keep it short: every Ask question carries all of it.
- When a control or a screen changes, change this file in the same commit.
-->

## About Simmer
Simmer is a recipe collection that runs on the household's own server. Recipes are stored as Cooklang text files, and every change is kept in a history. What each person sees depends on what they are allowed to do: reading, adding, changing, removing recipes, using the AI features, the shopping lists, and administering the server. Buttons for things someone may not do are not shown. Some features can be switched off by the administrator; this guide only lists the features that are on.

## The top bar and the menu
- The search field (a magnifier button on a phone) searches the recipes and opens Home with the results.
- "Start a timer" (the timer button) starts a kitchen timer of any length; see Timers. On a very narrow screen it is in the menu instead.
- "Add recipe" opens the Add screen.
- "Shopping list" opens the shopping list (where the lists are on).
- The menu (top right) holds: Meal plan (where it is on), Shopping list, Library, Theme (colour palette and light, dark or match device), "Open on phone" (a QR code of the page you are on, to open it on a phone or print as a label), "Install app" (where the browser can install Simmer as an app; on an iPhone or iPad it shows the steps: Share, then Add to Home Screen, then Add), Settings (administrators), "Connect an AI assistant" (where it is offered), "Change password" (local accounts), and Log in or Log out.

## Home: the recipe list
- Home lists every recipe as cards or as a list (a switch; the choice is kept in this browser).
- Filters: a category and tags, as pills, or as menus when the administrator set up tag groups (a menu per group, and "Other tags" for the tags that are in no group). Each option shows how many recipes it would give. On a phone the menus are behind a "Filters" button: it opens a panel with every menu, where the choices are made first and then applied with "Show N recipes", and the chosen filters show beside the button, each with an × to remove it. Filters and search are part of the address, so a filtered list can be bookmarked.
- Recipes that are variations of another recipe carry a "Variation" badge; a "Variations" switch (All, Only, Hide) appears once the collection has any.
- "Select recipes" (the icon of two ticked rows, left of the Cards / List icons) puts the list in select mode: tick recipes (or "Select all" for everything matching the search and filters), then Export them as a backup archive or Remove them (with permission; a preview is shown first). Escape or Done leaves select mode.

## Home: Ask
<!-- needs: ask -->
The Ask button on Home answers general cooking questions and questions about using Simmer. For a question about one recipe, open the recipe and use its own Ask button. Asking needs a login and the permission to use AI.

## Home: Ask and the meal plan
<!-- needs: ask, meal_plan -->
For someone who may see the meal plan, Home's Ask also sees it: "Sometime" and the days from yesterday to two weeks ahead, with servings, ticks and notes. So it can answer "What is for dinner on Thursday?". It only reads the plan. Every question asked there carries the plan to the AI service.

## Home: today's meals
<!-- needs: meal_plan, home_today -->
A line at the top of Home shows today's recipes and leftovers from the meal plan. A recipe opens at its planned servings; "Meal plan" opens the plan. A ticked meal stays, quiet; ticking is done on the plan page. On a day without a meal the line is not there. An administrator switches it on in Settings → Meal plan ("Today's meals on Home").

## A recipe's page
- At the top: title, description, time and servings, categories and tags. A saved variation says which recipe it was adapted from.
- Ingredients are a checklist: tap to tick (ticks last for this tab; "Clear" under the list resets them). On a phone the list folds away.
- Method steps show ingredient, cookware and timer chips. Tapping a timer chip starts a timer in the timer dock at the bottom of the screen (see Timers); tapping the chip again pauses or resumes it, and once it is done, resets it.
- Buttons: Cook, Scale, and depending on what is on and allowed: "Add to list" (a cart with a plus; beside a picture and on a phone it is that icon alone), Ask.
- The "More actions" menu (the … button): "Make a variation" (first, where the AI may write new recipes for you), Download .cook, Share, Print, History, "Keep screen on", and for those who may delete recipes, Delete. Those who may change recipes have an Edit button (a pencil) just before this menu.
- "Add a note" under the method (logged in) adds a dated remark with your name to a Notes section of the recipe, without opening the editor. To change or remove a note, edit the recipe.
- Variations of the recipe are listed under the method. "Original pictures" (the card or page a recipe was read from) are a small row near the end.
- The raw recipe file is in a disclosure at the end of the page.

## Cook mode
"Cook" opens a full-screen view with one step at a time in large type and the ingredients that step uses. Move with Previous and Next, the arrow keys, Space, or a swipe. "Ingredients" opens the whole list as a checklist (shared with the recipe page). Timer chips work as on the page, and the timer button in the bar starts a timer of any length. The screen stays on while cooking where the browser allows it. After the last step comes a Done screen. Cook mode works without logging in.

## Timers
- "Start a timer" (in the top bar, in the menu on a very narrow screen, and in cook mode's bar) starts a timer of any length that belongs to no recipe. Tap a preset (1 minute to 1 hour) to start at once, or enter hours, minutes and seconds (up to 24 hours) and choose Start. An optional name ("eggs") labels it; without one it is named by its length. Several can run at once.
- Timers run in the dock at the bottom of the screen while you move around the app: pause, +1 minute, cancel. A finished timer you started this way has "Start again", which runs it again for the same time.
- When a timer is done it beeps (and vibrates where the device can) every few seconds for up to a minute, until you dismiss it, start it again or add a minute. The browser tab's title shows the time left of the timer that ends first, or "Timer done".
- Timers live in this browser tab: running timers survive a reload, but timers do not ring when the tab is closed or the phone is locked, and they are not shared with other devices. Keep the tab open and the screen on (cook mode keeps it on).

## Keep screen on
"Keep screen on" in a recipe's "More actions" menu stops the screen going dark while a recipe page is open (where the browser supports it). It is on until turned off, and the choice is kept in this browser.

## Scaling a recipe
"Scale" opens a sheet. "Scale by" chooses how: Servings, Factor, or Ingredient (pick an ingredient and enter how much of it you have). The result updates as you type, and a scaled amount can be edited by hand. Nothing is saved, but "Save as new recipe" (logged in) opens the scaled recipe in the editor as a new recipe, marked as a variation of the original.

## Smart scaling with AI
<!-- needs: smart_scale -->
In the Scale sheet, "Refine with AI" asks the AI for the same target and shows where its amounts differ from simple multiplication, with advice such as practical amounts (whole eggs) and changes to steps or pan sizes. You can add notes such as "I have 3 eggs". The advice is shown beside the recipe, never written into it.

## Amounts by weight
A "By weight" toggle beside the Ingredients heading (shown when the recipe has amounts that can be weighed) converts cups and spoons to grams on the page, in the list and in the steps. While it is on, a small options button "Weight options" (an icon of two sliders) sits just left of it and opens two settings that can be ticked or unticked. By default only dry ingredients are weighed; "Liquids" weighs liquids as well. Amounts below a tablespoon stay as spoons unless "Small spoon amounts" is ticked: then teaspoons down to 1/16 tsp become grams to two significant figures (for example 0.38 g), which needs a scale that reads 0.1 g; pinches and dashes always stay as written. Plain "kosher salt" stays in spoons because brands weigh very differently; the line under it gives the weight for Diamond Crystal and for Morton. Write the brand in the ingredient name to have it converted. Recipe units "c", "T" and "t" are read as cup, tablespoon and teaspoon. Converted amounts are estimates, marked ≈ with one line about it under the list, and say what they were converted from. Ingredients the weight table does not know stay as written. "Keep these weights" (for those who may change recipes) saves the weights into the recipe. The choice applies to every recipe page in this browser, and to Scale, Cook mode, Share and Print.

## Looking up weights with AI
<!-- needs: smart_scale -->
When "By weight" leaves some ingredients as written because the weight table does not know them, "Look up with AI" asks the AI for their weight.

## Asking about a recipe
<!-- needs: ask -->
A recipe's Ask button opens a chat about that recipe (the AI sees the recipe). Each ingredient row has a Substitute button that opens Ask with "What can I use instead of ...?" filled in, plus chips such as "Dairy free". AI answers can be wrong and need checking. Under an answer, "Make this a variation" turns the answer into a variation.

## Variations
<!-- needs: ask, drafts -->
"Make a variation", the first item of the "More actions" menu (the … button) on a recipe page, asks the AI to rewrite the recipe as a new one: say what to change in your own words or tap an example (Easier on heartburn, Vegetarian, Less sugar, Dairy-free). "Copy the original main picture" keeps the picture. Then:
- "Make the variation" opens the result in the editor as a new recipe, marked as a variation of the original. The original is never changed.
- "Use once" keeps the result only in this browser for a while, as a temporary recipe you can cook from and print without saving. From there you can "Save as a recipe", "Replace the original…" (with permission), or Discard.

## Marking a variation by hand
In the editor, "Mark as a variation of…" (under Advanced for a new recipe, under File for an existing one) links a recipe to the one it was adapted from; Remove in the "Variation of" row drops the link.

## Sharing, printing and downloading
- More actions → Share: send the recipe as text (and its picture if ticked) through the phone's share sheet, copy it as text, or save it as a PDF. It never includes this server's address, since the server is usually only reachable at home.
- More actions → Print prints a clean page.
- More actions → Download .cook saves the recipe file.
- "Open on phone" in the main menu shows a QR code of the page.
- "Install app" in the main menu puts Simmer on the home screen as an app, with its own icon and window. It shows only where the browser can do that: Chrome, Edge and Samsung Internet open their own install dialog, and an iPhone or iPad shows the steps instead, because Apple offers no install dialog. Firefox, Safari on a Mac and the installed app itself have no such item. On a phone the shopping list (where the lists are on) offers it once too ("Keep Simmer on your home screen"). The installed app keeps its own sign-in, so you log in there once more.

## History and restoring
More actions → History lists every saved version of the recipe, newest first, with the date and who saved it. Open a version to see the recipe as it was, "Show changes" to see what that save changed, and "Restore this version" (for those who may edit) to bring it back. Restoring saves the old text as a new version, so nothing is lost.

## Deleted recipes
A deleted recipe can be brought back by an administrator: Settings → Recently deleted → Preview or Restore.

## Adding a recipe
"Add recipe" offers four ways:
- "Type it in" opens an empty editor.
- From a web address: paste the link to a recipe page. Pages that carry recipe data are read without AI, together with the notes of the recipe card.
- The other ways are listed below when they are available.
Nothing is saved until you press Save in the editor. A link to the original can be added and is kept as the recipe's source.

## Adding from text, web pages without recipe data, and several recipes at once
<!-- needs: drafts -->
- From text: paste a recipe from anywhere and the AI turns it into a draft.
- Web pages without recipe data are read by the AI too.
- When the material holds several recipes, Simmer lists them: tick the ones you want. One opens in the editor; several are walked through one after another ("Save and next", Skip). "Draft as one recipe" keeps them together.
- "Save as a recipe" under a recipe that Home's Ask wrote opens it as a draft.
- AI drafts can be wrong: check them before saving.

## Adding from pictures
<!-- needs: picture_drafts -->
From a picture: take or upload photos of a recipe card, a cookbook page or a screenshot, and the AI reads them into a draft. The photos are kept with the recipe as "Original pictures".

## Adding from a video
<!-- needs: video -->
A link to a cooking video (YouTube, Instagram, TikTok, Facebook, Dailymotion) pasted into the web address field is read as a video and turned into a draft by the AI. Hashtags in the video's caption that name a category or tag the collection already has (#mealprep for "meal-prep", #soup for "Soups") are put on the draft; other hashtags are left out. A draft also opens with the category and tags the collection already has that fit the recipe, marked as suggested with a dashed outline; remove one with its ×, or all of them with "Remove all" in the notice above the form.

## The editor
"Edit" (the pencil button on a recipe's page, before the More actions menu) or a new recipe opens the editor: "About" (title, description, servings, times, source, author, categories, tags, pictures) and "Ingredients and steps" written in Cooklang, with an insert toolbar and a help disclosure that explains the notation (for example: Cook @spaghetti{200%g} in a #large pot{} for ~{9%minutes}.). A live preview shows the result (on a phone, switch between Form and Preview). "Suggestions" under the steps point out possible mistakes but never block saving. Pictures can be uploaded in the Pictures section or placed in a step with the toolbar's Picture button. Leaving with unsaved changes asks first.

## Pictures made by AI
<!-- needs: picture_gen -->
A recipe without a main picture offers "Create a picture with AI" where the picture would be (logged in). An optional hint says how it should look. It takes a minute or two; then choose "Use this picture", "Try again" or Cancel. The editor's Pictures section offers the same. AI pictures carry a small label.

## Importing and the sample recipes
Import (the "Import them" link on the Add screen, or Library → Backup and import) brings in:
- a Simmer backup archive, a zip of .cook files or loose .cook files;
- exports of other recipe apps: Paprika, Mealie, Tandoor, Nextcloud Cookbook, schema.org Recipe JSON;
- a git repository at an https address (administrators also: an ssh address, a repository or a folder on the server);
- a list of web addresses (typed, pasted, or from a bookmarks file).
A preview shows what is new, already here, or matches an existing recipe; for each match choose keep mine, use the imported one, or keep both, and "Compare" shows both side by side. Nothing changes until you apply. The sample recipes can be added with one button there, and removed again with "Remove the sample recipes".

## Backups and the Library
The Library (main menu) shows the sync state, any recipe files that could not be read, and "Backup and import": Export backup downloads every recipe and picture as one archive. Administrators also find Backup in Settings, with the option to include accounts.

## Shopping lists
<!-- needs: shopping_lists -->
- On a recipe, "Add to list" shows a preview before anything is written: pick the list and the servings, untick lines you don't need, answer questions about amounts that cannot simply be added, and add sub-recipes' ingredients. Staples (things you always have) are left out; one tap adds one back. Then "Add".
- The list (the cart icon in the top bar, or Shopping list in the menu) groups lines by aisle in your store's order, or by recipe. Tick a line to move it to "In the cart"; "Clear" empties the cart. Type in the field to add items (a pasted text of several lines adds each line). A line's menu edits it, deletes it (with Undo), or marks it "I always have this" to make it a staple.
- The side panel lists the recipes on the list: change their servings, refresh one that changed, or remove it. A recipe leaves the panel by itself once its last line is cleared from the cart or deleted, so adding it again next time starts fresh.
- The list picker beside the title makes a new list; the list menu renames, sets the default, archives or deletes lists.
- "Send": copy the list as text, print it (with a QR code back to the list), or see its sync state with a linked app.
- "Staples and aisles" (from the list menu): your staples (with synonyms and "Running low"), "Skip staples when adding recipes", the order of the store's aisles (drag or use the arrow keys), and which aisle each food goes in.
- Lists change live: another phone's ticks show within seconds.

## Shopping list suggestions by AI
<!-- needs: shopping_lists, shopping -->
When a food is new, the AI suggests its aisle, and it suggests how to combine amounts that cannot simply be added. Suggestions are marked "suggested by AI" and can be changed.

## Shopping lists in other apps
<!-- needs: shopping_lists -->
An administrator can link the lists to Home Assistant, a CalDAV task list or a webhook (Settings → Shopping lists → "Where lists go"), with "Test connection", "Which list goes where", "Sync now" and "Stop syncing".

## Using the shopping list without a connection
<!-- needs: shopping_lists -->
When an administrator turns on offline use (Settings → Shopping lists; the server must be reached over https), a list that was opened once stays readable in the shop without a connection. Ticks made offline wait and are sent when the connection is back.

## Meal plan
<!-- needs: meal_plan -->
- The meal plan (the calendar icon in the top bar, or Meal plan in the menu) shows seven days in a row, starting on any day. It opens on today, or on yesterday when yesterday has a meal or leftovers not ticked. The arrows move a day or a week (a week jumps to the first day of the week, set in Settings → Meal plan); Today puts today first. On a phone the days are one list.
- "Sometime" (the shelf, above the days) holds meals without a day. A shelf card's menu has "Cooked today" (it goes to today, ticked), Move and Remove. A meal moved to the shelf loses its leftovers and its tick; Undo brings them back.
- "Add" on a day or the shelf: search for a recipe, or on a day "A note instead" ("Eating out"). A recipe's More menu has "Add to meal plan", with "Sometime", the next 14 days and the servings.
- The round tick on a card marks a meal cooked or leftovers eaten; press it again to take it away. The × in a card's corner (under the mouse or with keyboard focus) removes it.
- A card's menu: Open recipe and Cook (both at the planned servings), Change servings, Cooked or Eaten, Move, To the shelf, "Shift from here", "Leftovers on another day", Edit note, Remove. Leftovers are eaten but not bought again and are never before their meal; a meal cannot be moved past its leftovers.
- Shifting: "Shift uncooked meals a day" in the page's More menu moves every unticked meal from today on one day later; "Shift from here" on a card does it from that card. When a free day comes before the last meal, it asks whether to stop there or move everything. Notes and ticked meals stay. Undo puts all of it back.
- Move picks the day (or "Sometime") and the place among its cards. With a mouse on a wide screen a card can be dragged instead; Escape puts it back.

## The meal plan in a calendar app
<!-- needs: meal_plan, meal_plan_feed -->
"Calendar feed…" in the meal plan's More menu shows a private address that a calendar app subscribes to. Each meal, leftovers and note with a day is an all-day event; the shelf is not in it, and changing an event in the calendar changes nothing in Simmer. "Add to calendar" opens Calendar on an iPhone, an iPad or a Mac, and a phone's camera can scan the code. On Android, add the address in Google Calendar on its web page, under "From URL". Whoever has the address can read the plan without logging in. An administrator turns the feed on, sets how many past days it keeps and can replace the address (the old one stops for everyone) in Settings → Meal plan.

## Meal plan suggestions by AI
<!-- needs: meal_plan, plan_suggest -->
"Suggest meals for free days…" in the meal plan's More menu asks an AI model to pick meals from your recipes for the free days shown (days without a meal, leftovers or a note, from today on), or for the shelf when every day is planned. The dialog has "What are you after?" ("Three quick dinners, one vegetarian."; empty means any meals that fit), "Use up" (what you have at home) and two ticks: prefer recipes that share ingredients with this week's meals, and leave out what was planned in the last 4 weeks. Cancel stops it. Each free day gets a dashed card with the reason. Nothing is planned until you keep it: Keep, Keep all (one Undo) or Discard. Other shows more ideas for the day. A day's picker has "Suggest something for Sunday" above its search. "Suggest" can add new dishes or offer only new ones; "Make a draft" opens the editor, and saving plans it.

## Shopping list from the meal plan
<!-- needs: meal_plan, shopping_lists -->
"Build shopping list" on the meal plan puts the recipes of the seven days shown (from today when today is among them, or other days you choose) on a list, after showing what it will do. Leftovers and notes add nothing. Running it again updates the list: recipes taken off the plan come off, new ones are added, changed servings follow. A recipe removed from the list by hand, or bought and cleared, stays off unless you tick it in the dialog. On the list each such recipe shows its day. "Meals on the shelf", ticked at first, adds the shelf's meals; they show "Sometime". Cooked meals are not added, and one already on the list stays. Ticking a meal that still has lines to buy asks: "Remove from the list" or "Keep".

## AI assistants (MCP)
<!-- needs: mcp -->
"Connect an AI assistant" in the main menu shows the address an AI assistant (such as Claude) can use to reach the collection over MCP, and whether it may only read or also change recipes. Administrators also see the access token and ready-made setup for common clients, and can generate or replace the token.
If the server is set up for sign-in with an account (an OIDC provider), the dialog first shows "Sign in with your account": the address, where the assistant sends you to sign in, and that what the assistant may do also depends on that account. Assistants such as Home Assistant also ask for a client ID and secret; these come from whoever runs the sign-in provider, not from Simmer. The dialog has the steps for Home Assistant, which can only connect by signing in: open “Home Assistant” there (add the integration “Model Context Protocol” in Home Assistant, enter the server address, the client ID and secret, then sign in). The access token part may then be switched off, so that only assistants that sign in can connect. Administrators switch sign-in on and name the provider in Settings, "Sign in with an OIDC provider", without a restart, and can press "Test the sign-in provider" there before saving to try the values they typed.

## Accounts and logging in
Log in and Log out are in the main menu. A local account can use "Change password" there. Administrators add people, change their role, set passwords and remove accounts in Settings → People, and set what each group may do in "Who may do what".

## Settings (administrators)
Settings (main menu, administrators only) has these sections: People, Who may do what, Logging in, AI features (switch features on and off, choose the provider and models), AI assistants (MCP), Shopping lists, How this server is reached, Database and recipe store, Backup, Recently deleted, Video import tools (check and update yt-dlp), Logs, and Other settings. Changes apply when saved; a few say "applies after a restart".
