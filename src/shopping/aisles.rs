//! Aisles (section 3.5): the default aisles in order, and a rule-based guess of a food's aisle.
//!
//! The guess, in order:
//!
//! 1. the food key in the built-in table [`FOODS`] (its names are made into food keys the same
//!    way);
//! 2. the first word: "frozen ..." is Frozen, "canned ..." or "tinned ..." is Soups & canned,
//!    "dried <herb>" (also "dried ... leaves") and "dried ... chilies" are Spices, "dried ...
//!    beans" (peas, chickpeas, lentils) are Pasta, rice & grains, "fresh <herb>" is Produce;
//! 3. a shorter run of the key's last words in the table ("smoked salmon" finds "salmon",
//!    "ground beef" finds "beef");
//! 4. the last word ([`LAST_WORD`]): "... flour" is Baking, "... oil" and "... sauce" are
//!    Condiments & oils, "... stock" is Soups & canned, "... cheese" is Dairy & eggs, and so on.
//!
//! A food whose last word would say the wrong aisle is in the table by name, which wins:
//! "chili oil" and "preserved mustard greens" are International, though "... oil" is
//! Condiments & oils and "... greens" Produce. Words that mean different aisles for
//! different foods ("paste", "spread", "mix") have no last-word rule: their foods are in the
//! table one by one, and so are the powders that are not spices ("custard powder").
//!
//! Anything else is `None`; the caller files it under Other.

use std::collections::HashMap;
use std::sync::OnceLock;

use super::food_key;

pub const PRODUCE: &str = "Produce";
pub const BAKERY: &str = "Bakery";
pub const MEAT: &str = "Meat & seafood";
pub const DAIRY: &str = "Dairy & eggs";
pub const FROZEN: &str = "Frozen";
pub const GRAINS: &str = "Pasta, rice & grains";
pub const CANNED: &str = "Soups & canned";
pub const BAKING: &str = "Baking";
pub const SPICES: &str = "Spices";
pub const CONDIMENTS: &str = "Condiments & oils";
pub const INTERNATIONAL: &str = "International";
pub const SNACKS: &str = "Snacks";
pub const DRINKS: &str = "Drinks";
pub const HOUSEHOLD: &str = "Household";
pub const OTHER: &str = "Other";

/// The default aisles, in the order a store starts with.
pub const DEFAULT_AISLES: &[&str] =
    &[PRODUCE, BAKERY, MEAT, DAIRY, FROZEN, GRAINS, CANNED, BAKING, SPICES, CONDIMENTS, INTERNATIONAL, SNACKS, DRINKS, HOUSEHOLD, OTHER];

/// Common foods by aisle. Names as a recipe writes them; they are made into food keys.
pub const FOODS: &[(&str, &[&str])] = &[
    (PRODUCE, &[
        "onion", "red onion", "shallot", "garlic", "ginger", "fresh ginger", "potato", "sweet potato", "carrot", "celery", "celeriac",
        "leek",
        "green onion", "bell pepper", "chili pepper", "jalapeno", "serrano pepper", "habanero", "poblano", "tomato", "cherry tomatoes",
        "cucumber", "zucchini", "eggplant", "aubergine", "squash", "butternut squash", "pumpkin", "broccoli", "cauliflower", "cabbage",
        "brussels sprouts", "kale", "spinach", "lettuce", "romaine", "iceberg lettuce", "arugula", "rocket", "watercress", "chard",
        "bok choy", "pak choi", "asparagus", "green beans", "snow peas", "sugar snap peas", "corn on the cob", "mushroom", "shiitake",
        "portobello", "avocado", "lemon", "lime", "orange", "grapefruit", "apple", "pear", "banana", "grapes", "strawberries",
        "blueberries", "raspberries", "blackberries", "cranberries", "cherries", "peach", "nectarine", "plum", "apricot", "mango",
        "pineapple", "papaya", "kiwi", "melon", "watermelon", "cantaloupe", "pomegranate", "fig", "rhubarb", "beet", "beetroot",
        "radish", "turnip", "parsnip", "rutabaga", "fennel", "artichoke", "okra", "sprouts", "bean sprouts", "parsley", "cilantro",
        "coriander leaves", "basil", "mint", "dill", "chives", "thyme", "rosemary", "sage", "tarragon", "oregano leaves", "lemongrass",
        "bay leaves", "microgreens", "salad greens", "mixed greens", "spring mix", "herbs", "horseradish root", "plantain", "yam",
        "jicama", "tomatillo", "kohlrabi", "endive", "radicchio", "frisee", "scallion", "lemon zest", "lime zest", "lemon juice",
        "lime juice", "garlic clove", "head of garlic", "peas", "green peas", "corn",
        "celery stalk", "celery rib", "celery sticks", "fennel bulb", "garlic bulb", "ginger root", "fresh turmeric", "turmeric root",
        "lemongrass stalk", "galangal", "courgette", "swede", "haricots verts", "mangetout", "broccolini", "romanesco", "cavolo nero",
        "escarole", "mache", "mizuna", "tatsoi", "purslane", "pea shoots", "chanterelles", "morels", "chayote", "bitter melon",
        "winter melon", "long beans", "yardlong beans", "snake beans", "runner beans", "broad beans", "string beans", "wax beans",
        "french beans", "daikon", "lotus root", "taro", "cassava", "yuca", "gai lan", "choy sum", "yu choy", "water spinach",
        "napa cabbage", "thai chili", "bird's eye chili", "red chili", "green chili", "red chilli", "green chilli", "fresh chili",
        "fresh chilli", "chilli", "fresno chili", "serrano chile", "serrano chili", "scotch bonnet", "ramps", "garlic scapes",
        "fiddleheads", "sunchokes", "salsify", "nopales", "epazote", "culantro", "shiso", "chervil", "lovage", "sorrel", "lemon balm",
        "fresh coriander", "lychee", "persimmon", "quince", "clementine", "mandarin", "tangerine", "kumquat", "guava", "honeydew",
        "red currants", "redcurrants", "black currants", "blackcurrants", "corn kernels", "cauliflower rice", "pomegranate seeds",
        "pomegranate arils",
        "fresh coconut", "coleslaw mix", "lemon peel", "orange peel",
    ]),
    (BAKERY, &[
        "bread", "white bread", "sandwich bread", "sourdough", "sourdough bread", "baguette", "ciabatta", "focaccia", "brioche",
        "challah", "rye bread", "whole wheat bread", "pita", "pita bread", "naan", "flatbread", "tortilla", "flour tortilla",
        "corn tortilla", "wrap", "bagel", "english muffin", "croissant", "hamburger bun", "hot dog bun", "bun", "roll", "dinner roll",
        "bread roll", "breadcrumbs", "panko", "croutons", "muffin", "pound cake", "ladyfingers", "pie crust", "pizza dough", "puff pastry",
        "phyllo", "filo pastry",
        "bread crumbs", "dry bread crumbs", "dried bread crumbs", "lavash", "shortcrust pastry", "pie shell", "pie pastry",
        "puff pastry sheets", "phyllo dough", "filo dough", "phyllo sheets", "filo sheets", "savoiardi", "crumpets", "chapati", "roti",
        "paratha", "pumpernickel", "cornbread",
    ]),
    (MEAT, &[
        "chicken", "chicken breast", "chicken thigh", "chicken drumstick", "chicken wing", "whole chicken", "ground chicken", "turkey",
        "ground turkey", "turkey breast", "beef", "ground beef", "steak", "sirloin", "ribeye", "flank steak", "skirt steak",
        "brisket", "chuck roast", "beef chuck", "stew meat", "short ribs", "veal", "pork", "pork chop", "pork loin", "pork tenderloin",
        "pork shoulder", "pork butt", "pork belly", "ground pork", "ribs", "spare ribs", "baby back ribs", "ham", "bacon", "pancetta",
        "prosciutto", "salami", "pepperoni", "chorizo", "sausage", "italian sausage", "bratwurst", "hot dog", "lamb", "ground lamb",
        "lamb chop", "leg of lamb", "duck", "duck breast", "goat", "venison", "fish", "salmon", "salmon fillet", "smoked salmon", "cod",
        "haddock", "halibut", "tilapia", "trout", "tuna steak", "sea bass", "snapper", "mackerel", "sardines", "anchovies", "shrimp",
        "prawns", "scallops", "mussels", "clams", "oysters", "crab", "crab meat", "lobster", "squid", "calamari", "octopus",
        "white fish", "deli meat", "roast beef", "corned beef", "pastrami", "meatballs", "tofu", "tempeh", "seitan",
        "andouille", "kielbasa", "sausage meat", "chicken legs", "chicken livers", "chicken tenders", "oxtail", "beef shin",
        "beef cheeks", "beef tenderloin", "tri tip", "top round", "bottom round", "eye of round", "london broil", "ham hock", "gammon",
        "lardons", "guanciale", "mortadella", "coppa", "nduja", "soppressata", "capicola", "speck", "lap cheong", "chinese sausage",
        "char siu", "carnitas", "lamb shoulder", "lamb leg", "lamb shanks", "lamb neck", "mutton", "veal cutlets", "veal shanks",
        "osso buco", "duck legs", "quail", "rabbit", "pheasant", "cornish hen", "game hen", "goose", "bison", "sea bream", "bream",
        "swordfish", "monkfish", "pollock", "hake", "sole", "flounder", "plaice", "catfish", "mahi mahi", "branzino", "perch", "carp",
        "herring", "kippers", "whitebait", "sprats", "eel", "fish roe", "caviar", "crawfish", "crayfish", "langoustines", "cockles",
        "lobster tails", "crab legs", "king crab", "abalone", "bone marrow", "marrow bones", "soup bones", "chicken carcass",
        "chicken feet", "pork hock", "pork knuckle", "pig trotters", "tripe", "salt pork", "fatback", "tofu puffs",
    ]),
    (DAIRY, &[
        "milk", "whole milk", "buttermilk", "cream", "heavy cream", "light cream", "half and half", "sour cream", "creme fraiche",
        "yogurt", "greek yogurt", "butter", "unsalted butter", "margarine", "ghee", "egg", "egg whites", "egg yolks",
        "cheese", "cheddar", "mozzarella", "fresh mozzarella", "burrata", "parmesan", "pecorino", "feta", "goat cheese", "blue cheese",
        "gorgonzola", "brie", "camembert", "gruyere", "swiss cheese", "provolone", "monterey jack", "pepper jack", "colby", "havarti",
        "gouda", "halloumi", "paneer", "ricotta", "cottage cheese", "cream cheese", "mascarpone", "queso fresco", "cotija",
        "string cheese", "plant milk", "almond milk", "oat milk", "soy milk", "whipped cream", "custard", "pudding", "kefir", "quark",
        "crema", "mexican crema", "labneh", "skyr", "creamer", "coffee creamer", "eggnog", "parmigiano reggiano", "pecorino romano",
        "grana padano", "fontina", "taleggio", "emmental", "emmentaler", "comte", "chevre", "stilton", "roquefort", "manchego", "asiago",
        "romano", "jarlsberg", "raclette", "edam", "red leicester", "double gloucester", "wensleydale", "cheese curds", "velveeta",
        "ricotta salata", "boursin", "neufchatel", "fromage frais", "cheese spread",
    ]),
    (FROZEN, &[
        "ice cream", "frozen yogurt", "sorbet", "gelato", "ice", "ice cubes", "frozen pizza", "frozen fries", "french fries", "tater tots",
        "frozen vegetables", "frozen berries", "frozen fruit", "frozen spinach", "edamame", "frozen dumplings", "fish sticks",
        "frozen shrimp", "popsicles", "frozen waffles", "frozen pie crust",
        "hash browns", "potstickers", "gyoza", "whipped topping", "cool whip", "spring rolls", "egg rolls", "pierogi", "fish fingers",
    ]),
    (GRAINS, &[
        "pasta", "spaghetti", "linguine", "fettuccine", "tagliatelle", "pappardelle", "penne", "rigatoni", "fusilli", "farfalle",
        "macaroni", "elbow macaroni", "orzo", "lasagna", "lasagne sheets", "ravioli", "tortellini", "gnocchi", "egg noodles", "noodles",
        "rice noodles", "ramen noodles", "udon", "soba", "glass noodles", "vermicelli", "rice", "white rice", "brown rice",
        "basmati rice", "jasmine rice", "arborio rice", "wild rice", "sushi rice", "quinoa", "couscous", "bulgur", "barley",
        "pearl barley", "farro", "freekeh", "millet", "polenta", "grits", "oats", "rolled oats", "steel cut oats", "quick oats",
        "oatmeal", "cereal", "granola", "muesli", "cornflakes", "lentils", "dried lentils", "split peas", "dried chickpeas",
        "dried beans",
        "bucatini", "orecchiette", "conchiglie", "pasta shells", "cannelloni", "manicotti", "capellini", "angel hair", "ditalini",
        "stelline", "ziti", "paccheri", "campanelle", "gemelli", "cavatappi", "radiatori", "rotini", "fregola", "trofie", "acini di pepe",
        "spaghettini", "ramen", "bulgur wheat", "wheat berries", "spelt", "kamut", "amaranth", "buckwheat", "kasha", "buckwheat groats",
        "teff", "sorghum", "black rice", "red rice", "forbidden rice", "mung beans", "adzuki beans", "cream of wheat", "farina",
        "rice krispies", "cheerios", "corn flakes", "bran flakes", "instant mashed potatoes", "mashed potato flakes", "potato flakes",
    ]),
    (CANNED, &[
        "stock", "broth", "chicken stock", "beef stock", "vegetable stock", "bouillon", "bouillon cube", "stock cube", "soup",
        "tomato soup", "cream of mushroom soup", "canned tomatoes", "crushed tomatoes", "whole peeled tomatoes",
        "tomato sauce", "tomato paste", "tomato puree", "passata", "chickpeas", "cooked chickpeas", "black beans", "kidney beans",
        "cannellini beans", "white beans", "pinto beans", "navy beans", "baked beans", "refried beans", "cooked beans",
        "cooked lentils", "canned corn", "canned tuna", "tuna", "canned salmon", "canned pumpkin", "pumpkin puree", "evaporated milk",
        "condensed milk", "sweetened condensed milk", "coconut cream", "artichoke hearts", "roasted red peppers", "olives",
        "black olives", "kalamata olives", "capers", "pickles", "sauerkraut", "chipotle in adobo", "green chiles", "water chestnuts",
        "bamboo shoots", "canned fruit", "applesauce",
        "spam", "hominy", "black-eyed peas", "fire roasted tomatoes", "stewed tomatoes", "sun-dried tomatoes", "san marzano tomatoes",
        "pickled jalapenos", "pickled red onions", "pickled onions", "pickled beets", "gherkins", "cornichons", "pepperoncini",
        "giardiniera", "pimientos", "pimento", "cranberry sauce", "fruit cocktail", "crushed pineapple", "tuna in olive oil",
        "tuna in water", "chipotle peppers in adobo sauce", "dulce de leche", "stock pot", "bouillon powder", "chicken bouillon powder",
        "vegetable bouillon powder", "stock powder", "chicken stock powder", "bouillon granules", "chicken bouillon granules",
    ]),
    (BAKING, &[
        "flour", "all-purpose flour", "bread flour", "cake flour", "pastry flour", "self-raising flour", "whole wheat flour",
        "almond flour", "coconut flour", "rice flour", "rye flour", "spelt flour", "cornmeal", "semolina", "cornstarch",
        "potato starch", "tapioca starch", "arrowroot", "sugar", "granulated sugar", "brown sugar", "powdered sugar", "caster sugar",
        "turbinado sugar", "coconut sugar", "baking powder", "baking soda", "yeast", "instant yeast", "active dry yeast",
        "cream of tartar", "vanilla extract", "vanilla", "vanilla bean", "almond extract", "cocoa powder", "chocolate",
        "dark chocolate", "milk chocolate", "white chocolate", "chocolate chips", "baking chocolate", "sprinkles", "food coloring",
        "gelatin", "agar", "corn syrup", "golden syrup", "molasses", "condensed milk powder", "milk powder", "shortening",
        "vegetable shortening", "lard", "marzipan", "almond paste", "shredded coconut", "desiccated coconut", "raisins",
        "dried cranberries", "dates", "dried apricots", "candied ginger", "graham cracker crumbs", "mini marshmallows",
        "marshmallows", "pie filling", "cake mix", "pudding mix", "meringue powder", "vital wheat gluten", "masa harina", "chia seeds",
        "flaxseed", "ground flaxseed", "poppy seeds",
        "bicarbonate of soda", "bicarb", "cornflour", "almond meal", "hazelnut meal", "ground hazelnuts", "treacle", "black treacle",
        "vanilla bean paste", "vanilla pod", "cocoa nibs", "gelatine", "gelatine sheets", "gelatin sheets", "leaf gelatine",
        "food colouring", "gel food coloring", "suet", "beef dripping", "duck fat", "jaggery", "besan", "atta", "jello", "jell-o",
        "jello powder", "gelatin dessert", "brownie mix", "pancake mix", "biscuit mix", "bisquick", "bisquick baking mix", "muffin mix",
        "cornbread mix", "frosting", "candy melts", "fondant", "chocolate chunks", "chocolate morsels", "butterscotch chips",
        "peanut butter chips", "toffee bits", "caramel bits", "chocolate bar", "candied peel", "mixed peel", "candied fruit",
        "candied orange peel", "glace cherries", "maraschino cherries", "crystallised ginger", "crystallized ginger", "stem ginger",
        "prunes", "sultanas", "currants", "dried figs", "dried cherries", "dried blueberries", "dried mango", "mincemeat",
        "custard powder", "pectin", "xanthan gum", "psyllium husk", "malt powder", "diastatic malt powder", "malted milk powder",
        "dry milk", "nonfat dry milk", "powdered milk", "buttermilk powder", "espresso powder", "instant espresso powder",
        "baker's ammonia", "citric acid", "glucose syrup", "stevia", "erythritol", "monk fruit", "monk fruit sweetener", "splenda",
        "cocoa butter", "carob powder", "nonpareils", "cookie crumbs", "tapioca pearls", "sago", "mochiko", "flax seeds",
        "hemp seeds", "hemp hearts", "agar agar", "baking cocoa", "pistachio paste", "wheat gluten", "chia",
    ]),
    (SPICES, &[
        "table salt", "kosher salt", "sea salt", "flaky sea salt", "black pepper", "peppercorns", "white pepper", "cinnamon",
        "ground cinnamon", "cinnamon stick", "cumin", "ground cumin", "cumin seeds", "coriander", "ground coriander", "coriander seeds",
        "paprika", "smoked paprika", "cayenne", "cayenne pepper", "chili powder", "chili flakes", "red pepper flakes", "turmeric",
        "ground ginger", "garlic powder", "onion powder", "curry powder", "garam masala", "nutmeg", "ground nutmeg", "cloves",
        "ground cloves", "allspice", "cardamom", "cardamom pods", "star anise", "fennel seeds", "mustard seeds", "mustard powder",
        "dried oregano", "dried basil", "dried thyme", "dried rosemary", "dried parsley", "dried dill", "italian seasoning",
        "herbes de provence", "dried bay leaves", "sumac", "za'atar", "five spice", "chinese five spice", "saffron", "celery salt",
        "celery seed", "garlic salt", "onion salt", "seasoning", "taco seasoning", "cajun seasoning", "old bay",
        "everything bagel seasoning",
        "msg", "nutritional yeast", "vanilla sugar",
        "crushed red pepper", "ground pepper", "lemon pepper", "salt and pepper", "aleppo pepper", "urfa pepper", "urfa biber",
        "sichuan pepper", "szechuan pepper", "long pepper", "juniper berries", "allspice berries", "rubbed sage", "dry mustard",
        "ground mustard", "oregano", "marjoram", "mexican oregano", "fenugreek", "kasuri methi", "kasoori methi", "amchur", "amchoor",
        "asafoetida", "hing", "kalonji", "ajwain", "saffron threads", "mace", "ground mace", "baharat", "dukkah", "berbere",
        "shichimi togarashi", "togarashi", "tajin", "annatto", "chile flakes", "star anise pods", "cassia bark", "dried orange peel",
        "black salt", "kala namak", "bouquet garni", "dried chilies", "dried chillies", "dried red chilies", "dried red chillies",
        "dried chiles", "dried red chiles", "dried chili peppers", "seasoning mix", "juniper",
    ]),
    (CONDIMENTS, &[
        "oil", "olive oil", "extra virgin olive oil", "vegetable oil", "canola oil", "sunflower oil", "coconut oil", "sesame oil",
        "avocado oil", "peanut oil", "cooking spray", "vinegar", "balsamic vinegar", "red wine vinegar",
        "white wine vinegar", "apple cider vinegar", "rice vinegar", "sherry vinegar", "ketchup", "mustard", "dijon mustard",
        "mayonnaise", "mayo", "aioli", "hot sauce", "sriracha", "tabasco", "worcestershire sauce", "bbq sauce", "barbecue sauce",
        "steak sauce", "salsa", "relish", "pickle relish", "horseradish", "salad dressing", "ranch dressing", "honey", "maple syrup",
        "agave syrup", "jam", "jelly", "marmalade", "peanut butter", "almond butter", "nutella", "tahini", "pesto", "marinara sauce",
        "pasta sauce", "alfredo sauce", "gravy", "soy sauce", "tamari",
        "cashew butter", "sunflower seed butter", "sunbutter", "apple butter", "cookie butter", "biscoff spread", "chocolate spread",
        "hazelnut spread", "lemon curd", "liquid smoke", "coconut aminos", "liquid aminos", "agave", "agave nectar", "vinaigrette",
        "tapenade", "salad cream", "miracle whip", "marmite", "vegemite", "chimichurri", "salsa verde", "salsa roja", "cooking wine",
        "worcestershire", "dijon",
    ]),
    (INTERNATIONAL, &[
        "fish sauce", "oyster sauce", "hoisin sauce", "teriyaki sauce", "sweet chili sauce", "chili garlic sauce", "gochujang",
        "gochugaru", "miso", "miso paste", "mirin", "sake", "rice wine", "shaoxing wine", "kimchi", "nori", "seaweed", "kombu",
        "wasabi", "pickled ginger", "curry paste", "red curry paste", "green curry paste", "coconut milk", "tamarind", "tamarind paste",
        "harissa", "ras el hanout", "preserved lemon", "pomegranate molasses", "rose water", "orange blossom water",
        "tortilla chips", "taco shells", "enchilada sauce", "chipotle", "adobo", "masa", "wonton wrappers",
        "dumpling wrappers", "rice paper", "spring roll wrappers", "panko breadcrumbs", "sambal oelek", "black bean sauce",
        "doubanjiang", "dashi",
        "chinese sesame paste", "sesame paste", "sui mi ya cai", "ya cai", "preserved mustard greens", "pickled mustard greens",
        "zha cai", "chili crisp", "chili crunch", "chili oil", "chilli oil", "lao gan ma", "sweet bean paste", "sweet bean sauce",
        "tianmianjiang", "chili bean paste", "chili bean sauce", "broad bean paste", "yellow bean sauce", "fermented black beans",
        "douchi", "fermented bean curd", "chinese black vinegar", "black vinegar", "chinkiang vinegar", "zhenjiang vinegar", "shaoxing",
        "chinese cooking wine", "shaoxing cooking wine", "doenjang", "ssamjang", "gochujang paste", "korean chili flakes", "red bean paste",
        "sweet red bean paste", "shrimp paste", "belacan", "kecap manis", "sweet soy sauce", "ponzu", "ponzu sauce", "furikake",
        "bonito flakes", "katsuobushi", "nori sheets", "wakame", "hijiki", "dashi powder", "dashi granules", "instant dashi", "hondashi",
        "dashi stock", "umeboshi", "natto", "xo sauce", "char siu sauce", "plum sauce", "duck sauce", "peanut sauce", "satay sauce",
        "sweet and sour sauce", "eel sauce", "unagi sauce", "tonkatsu sauce", "katsu sauce", "okonomiyaki sauce", "yakisoba sauce",
        "japanese mayonnaise", "kewpie mayonnaise", "kewpie", "hoisin", "nam pla", "tostadas", "tostada shells", "corn husks", "mole",
        "mole paste", "mole sauce", "achiote", "achiote paste", "sazon", "sofrito", "recaito", "adobo sauce", "chipotle chiles",
        "ancho chiles", "guajillo chiles", "pasilla chiles", "arbol chiles", "chiles de arbol", "dried ancho chiles",
        "dried guajillo chiles", "mulato chiles", "new mexico chiles", "taco sauce", "ginger garlic paste", "garlic ginger paste",
        "tikka paste", "tikka masala paste", "tandoori paste", "korma paste", "madras curry paste", "mango chutney", "lime pickle",
        "mango pickle", "papadums", "poppadoms", "papad", "tamarind concentrate", "harissa paste", "grape leaves", "vine leaves", "halva",
        "banana leaves", "coconut milk powder", "matzo", "matzo meal", "matzah", "dried shiitake mushrooms", "dried shiitake",
        "dried porcini", "dried porcini mushrooms", "dried mushrooms", "wood ear mushrooms", "dried tangerine peel",
    ]),
    (SNACKS, &[
        "chips", "potato chips", "crackers", "pretzels", "popcorn", "nuts", "almonds", "whole almonds",
        "slivered almonds", "walnuts", "pecans", "hazelnuts", "cashews", "peanuts", "pistachios",
        "pine nuts", "macadamia nuts", "trail mix", "dried fruit", "granola bar", "cookies", "biscuits", "graham crackers",
        "rice cakes", "sunflower seeds", "pumpkin seeds", "sesame seeds", "candy", "gummies", "jerky", "nut butter",
        "pepitas", "vanilla wafers", "nilla wafers", "m&ms", "peanut butter cups", "candy canes", "oreos", "popcorn kernels",
        "walnut halves", "pecan halves",
    ]),
    (DRINKS, &[
        "water", "sparkling water", "soda water", "club soda", "tonic water", "soda", "cola", "ginger ale", "ginger beer", "juice",
        "orange juice", "apple juice", "cranberry juice", "lemonade", "coffee", "ground coffee", "coffee beans", "espresso",
        "instant coffee", "tea", "green tea", "black tea", "tea bags", "wine", "red wine", "white wine", "dry white wine", "beer",
        "cider", "champagne", "prosecco", "vodka", "rum", "gin", "tequila", "whiskey", "bourbon", "brandy", "cognac", "vermouth",
        "sherry", "port", "kombucha", "coconut water", "sports drink",
        "lager", "stout", "ale", "guinness", "mezcal", "scotch", "kahlua", "amaretto", "grand marnier", "triple sec", "cointreau",
        "campari", "aperol", "kirsch", "calvados", "limoncello", "sambuca", "ouzo", "pernod", "baileys", "irish cream", "bitters",
        "angostura bitters", "grenadine", "everclear", "coke", "seltzer", "cold brew", "chai", "matcha", "matcha powder",
        "cocoa mix", "elderflower cordial", "cordial", "soju", "madeira", "marsala",
    ]),
    (HOUSEHOLD, &[
        "paper towels", "toilet paper", "tissues", "napkins", "aluminum foil", "foil", "plastic wrap", "cling film", "parchment paper",
        "baking paper", "wax paper", "zip bags", "freezer bags", "trash bags", "bin bags", "dish soap", "dishwasher tablets",
        "dishwasher detergent", "laundry detergent", "fabric softener", "sponges", "cleaning spray", "bleach", "hand soap", "soap",
        "shampoo", "conditioner", "toothpaste", "toothbrush", "deodorant", "batteries", "light bulbs", "candles", "matches",
        "toothpicks", "skewers", "cupcake liners", "muffin cups", "kitchen twine", "coffee filters", "charcoal", "pet food",
        "cat food", "dog food", "cat litter", "diapers", "wipes",
        "kitchen string", "butcher's twine", "cheesecloth", "cocktail sticks", "sandwich bags", "ziploc bags",
        "zip-top bags", "paper cups", "paper plates", "muffin liners", "baking cups", "oven bags", "piping bags",
    ]),
];

/// The last word of a key and its aisle, for keys the table does not know.
pub const LAST_WORD: &[(&str, &str)] = &[
    ("flour", BAKING), ("starch", BAKING), ("extract", BAKING), ("sugar", BAKING),
    ("oil", CONDIMENTS), ("vinegar", CONDIMENTS), ("sauce", CONDIMENTS), ("dressing", CONDIMENTS), ("ketchup", CONDIMENTS),
    ("mustard", CONDIMENTS), ("mayonnaise", CONDIMENTS), ("syrup", CONDIMENTS), ("jam", CONDIMENTS), ("butter", DAIRY),
    ("stock", CANNED), ("broth", CANNED), ("soup", CANNED), ("bean", CANNED),
    ("cheese", DAIRY), ("milk", DAIRY), ("cream", DAIRY), ("yogurt", DAIRY), ("yoghurt", DAIRY), ("egg", DAIRY),
    ("powder", SPICES), ("seasoning", SPICES), ("spice", SPICES), ("seed", SPICES), ("salt", SPICES), ("pepper", PRODUCE),
    ("noodle", GRAINS), ("pasta", GRAINS), ("rice", GRAINS), ("grain", GRAINS),
    ("bread", BAKERY), ("roll", BAKERY), ("bun", BAKERY), ("loaf", BAKERY), ("tortilla", BAKERY),
    ("sausage", MEAT), ("steak", MEAT), ("chop", MEAT), ("fillet", MEAT), ("filet", MEAT), ("breast", MEAT), ("thigh", MEAT),
    ("mince", MEAT), ("rib", MEAT), ("roast", MEAT), ("shrimp", MEAT), ("prawn", MEAT),
    ("juice", DRINKS), ("wine", DRINKS), ("beer", DRINKS), ("tea", DRINKS), ("coffee", DRINKS), ("soda", DRINKS),
    ("cracker", SNACKS), ("chip", SNACKS), ("nut", SNACKS), ("cookie", SNACKS),
    ("leaf", PRODUCE), ("lettuce", PRODUCE), ("berry", PRODUCE), ("herb", PRODUCE), ("squash", PRODUCE), ("mushroom", PRODUCE),
    // "leaves" and "chilies" are made singular as "leave" and "chily"
    ("leave", PRODUCE), ("green", PRODUCE), ("sprig", PRODUCE), ("stalk", PRODUCE), ("zest", PRODUCE), ("fruit", PRODUCE),
    ("chily", PRODUCE), ("chilly", PRODUCE),
    ("leg", MEAT), ("shank", MEAT), ("liver", MEAT), ("cutlet", MEAT), ("tenderloin", MEAT), ("loin", MEAT), ("shoulder", MEAT),
    ("belly", MEAT), ("cheek", MEAT), ("tail", MEAT), ("neck", MEAT), ("hock", MEAT), ("meat", MEAT), ("tender", MEAT),
    ("pastry", BAKERY), ("sweetener", BAKING), ("masala", SPICES), ("chutney", CONDIMENTS), ("wrapper", INTERNATIONAL),
    ("dal", GRAINS), ("dhal", GRAINS), ("daal", GRAINS), ("liqueur", DRINKS), ("schnapp", DRINKS),
];

/// Herbs that are Spices when "dried" and Produce when "fresh".
const HERBS: &[&str] = &["basil", "oregano", "thyme", "rosemary", "sage", "parsley", "dill", "tarragon", "mint", "chive", "marjoram", "bay leaf", "cilantro", "coriander"];

/// Last words of dried pulses: "dried black beans" are with the lentils, not the tins.
const PULSES: &[&str] = &["bean", "pea", "chickpea", "lentil"];

/// Last words of a chili: "dried red chilies" are Spices.
const CHILIES: &[&str] = &["chili", "chily", "chile", "chilli", "chilly"];

/// The words after "dried" or "fresh" name a herb: "basil", "mexican oregano" (by its last
/// word), "basil leaves", "thyme sprigs".
fn is_herb(rest: &str) -> bool {
    let bare = ["leaf", "leave", "sprig"].iter().find_map(|w| rest.strip_suffix(&format!(" {w}"))).unwrap_or(rest);
    [rest, bare].iter().any(|r| HERBS.contains(r) || r.rsplit(' ').next().is_some_and(|w| HERBS.contains(&w)))
}

fn table() -> &'static HashMap<String, &'static str> {
    static T: OnceLock<HashMap<String, &'static str>> = OnceLock::new();
    T.get_or_init(|| {
        let mut m = HashMap::new();
        for (aisle, names) in FOODS {
            for n in *names {
                m.entry(food_key(n)).or_insert(*aisle);
            }
        }
        m
    })
}

/// The aisle a food is guessed to be in, or `None` (the caller files it under Other). See the
/// module documentation for the rules.
pub fn aisle_for(food_key_: &str) -> Option<&'static str> {
    let key = food_key_.trim();
    if key.is_empty() {
        return None;
    }
    let t = table();
    if let Some(a) = t.get(key) {
        return Some(a);
    }
    let words: Vec<&str> = key.split_whitespace().collect();
    if words.len() > 1 {
        let rest = words[1..].join(" ");
        match words[0] {
            "frozen" => return Some(FROZEN),
            "canned" | "tinned" => return Some(CANNED),
            "dried" | "dry" => {
                let last = words[words.len() - 1];
                if is_herb(&rest) || matches!(last, "leaf" | "leave") || CHILIES.contains(&last) {
                    return Some(SPICES);
                }
                if PULSES.contains(&last) {
                    return Some(GRAINS);
                }
            }
            "fresh" if is_herb(&rest) => return Some(PRODUCE),
            _ => {}
        }
        for start in 1..words.len() {
            if let Some(a) = t.get(&food_key(&words[start..].join(" "))) {
                return Some(a);
            }
        }
    }
    let last = words.last()?;
    LAST_WORD.iter().find(|(w, _)| w == last).map(|(_, a)| *a)
}


#[cfg(test)]
mod tests {
    use super::*;

    fn a(name: &str) -> Option<&'static str> {
        aisle_for(&food_key(name))
    }

    #[test]
    fn the_table_has_each_food_once_and_only_default_aisles() {
        let mut seen: HashMap<String, (&str, &str)> = HashMap::new();
        let mut wrong = Vec::new();
        for (aisle, names) in FOODS {
            assert!(DEFAULT_AISLES.contains(aisle) && *aisle != OTHER, "{aisle}");
            for n in *names {
                if let Some((was_aisle, was)) = seen.insert(food_key(n), (aisle, n)) {
                    wrong.push(format!("{n:?} ({aisle}) has the key of {was:?} ({was_aisle})"));
                }
            }
        }
        let mut words = std::collections::HashSet::new();
        for (w, aisle) in LAST_WORD {
            assert!(DEFAULT_AISLES.contains(aisle) && *aisle != OTHER, "{w}: {aisle}");
            if !words.insert(*w) {
                wrong.push(format!("{w} twice"));
            }
            // matched against the key's last word, so it must be a key itself ("leaves" is "leave")
            if food_key(w) != *w {
                wrong.push(format!("{w} is not a key: {}", food_key(w)));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[test]
    fn dan_dan_noodles() {
        for (food, aisle) in [
            ("Chinese sesame paste", INTERNATIONAL),
            ("sui mi ya cai", INTERNATIONAL),
            ("preserved mustard greens", INTERNATIONAL),
            ("chili crisp", INTERNATIONAL),
            ("chili oil", INTERNATIONAL),
            ("Sichuan peppercorns", SPICES),
            ("doubanjiang", INTERNATIONAL),
            ("sweet bean paste", INTERNATIONAL),
            ("Shaoxing wine", INTERNATIONAL),
            ("Chinkiang black vinegar", INTERNATIONAL),
            ("black vinegar", INTERNATIONAL),
            ("five-spice powder", SPICES),
            ("bok choy", PRODUCE),
            ("ground pork", MEAT),
            ("fresh wheat noodles", GRAINS),
            ("scallions", PRODUCE),
            ("roasted peanuts", SNACKS),
            ("light soy sauce", CONDIMENTS),
            ("dark soy sauce", CONDIMENTS),
        ] {
            assert_eq!(a(food), Some(aisle), "{food}");
        }
    }

    #[test]
    fn a_sample_of_each_kitchen() {
        for (food, aisle) in [
            // East and Southeast Asia
            ("chili bean paste", INTERNATIONAL),
            ("fermented black beans", INTERNATIONAL),
            ("doenjang", INTERNATIONAL),
            ("kecap manis", INTERNATIONAL),
            ("bonito flakes", INTERNATIONAL),
            ("dashi powder", INTERNATIONAL),
            ("gyoza wrappers", INTERNATIONAL),
            ("dried shiitake mushrooms", INTERNATIONAL),
            ("galangal", PRODUCE),
            ("kaffir lime leaves", PRODUCE),
            ("Thai chilies", PRODUCE),
            ("daikon", PRODUCE),
            ("napa cabbage", PRODUCE),
            ("Chinese sausage", MEAT),
            // India
            ("chana dal", GRAINS),
            ("tandoori masala", SPICES),
            ("asafoetida", SPICES),
            ("kasuri methi", SPICES),
            ("dried fenugreek leaves", SPICES),
            ("curry leaves", PRODUCE),
            ("ginger garlic paste", INTERNATIONAL),
            ("mango chutney", INTERNATIONAL),
            ("besan", BAKING),
            ("jaggery", BAKING),
            // Mexico and Latin America
            ("guajillo chiles", INTERNATIONAL),
            ("dried red chilies", SPICES),
            ("Mexican oregano", SPICES),
            ("dried Mexican oregano", SPICES),
            ("Mexican crema", DAIRY),
            ("hominy", CANNED),
            ("pepitas", SNACKS),
            ("achiote paste", INTERNATIONAL),
            ("yuca", PRODUCE),
            ("dulce de leche", CANNED),
            // Middle East and the Mediterranean
            ("labneh", DAIRY),
            ("bulgur wheat", GRAINS),
            ("harissa paste", INTERNATIONAL),
            ("pomegranate seeds", PRODUCE),
            ("grape leaves", INTERNATIONAL),
            ("Parmigiano-Reggiano", DAIRY),
            ("guanciale", MEAT),
            ("orecchiette", GRAINS),
            ("sun-dried tomatoes", CANNED),
            // baking
            ("bicarbonate of soda", BAKING),
            ("cornflour", BAKING),
            ("almond meal", BAKING),
            ("vanilla bean paste", BAKING),
            ("espresso powder", BAKING),
            ("butterscotch chips", BAKING),
            ("sultanas", BAKING),
            ("monk fruit sweetener", BAKING),
            ("erythritol sweetener", BAKING),
            // the rest
            ("cavolo nero", PRODUCE),
            ("collard greens", PRODUCE),
            ("thyme sprigs", PRODUCE),
            ("celery ribs", PRODUCE),
            ("lemongrass stalks", PRODUCE),
            ("passion fruit", PRODUCE),
            ("lamb shanks", MEAT),
            ("chicken livers", MEAT),
            ("monkfish", MEAT),
            ("dried black beans", GRAINS),
            ("dry pinto beans", GRAINS),
            ("black-eyed peas", CANNED),
            ("chicken bouillon powder", CANNED),
            ("dry mustard", SPICES),
            ("crushed red pepper", SPICES),
            ("juniper berries", SPICES),
            ("cashew butter", CONDIMENTS),
            ("lemon curd", CONDIMENTS),
            ("hash browns", FROZEN),
            ("coffee liqueur", DRINKS),
            ("Irish cream", DRINKS),
            ("butcher's twine", HOUSEHOLD),
        ] {
            assert_eq!(a(food), Some(aisle), "{food}");
        }
    }

    #[test]
    fn a_food_by_name_beats_its_words() {
        // the table over the last word
        assert_eq!(a("preserved mustard greens"), Some(INTERNATIONAL));
        assert_eq!(a("mustard greens"), Some(PRODUCE));
        assert_eq!(a("chili oil"), Some(INTERNATIONAL));
        assert_eq!(a("truffle oil"), Some(CONDIMENTS));
        assert_eq!(a("black vinegar"), Some(INTERNATIONAL));
        assert_eq!(a("red wine vinegar"), Some(CONDIMENTS));
        assert_eq!(a("pomegranate seeds"), Some(PRODUCE));
        assert_eq!(a("caraway seeds"), Some(SPICES));
        assert_eq!(a("cashew butter"), Some(CONDIMENTS));
        assert_eq!(a("garlic butter"), Some(DAIRY));
        assert_eq!(a("celery ribs"), Some(PRODUCE));
        assert_eq!(a("pork ribs"), Some(MEAT));
        assert_eq!(a("bicarbonate of soda"), Some(BAKING));
        assert_eq!(a("cream soda"), Some(DRINKS));
        assert_eq!(a("Irish cream"), Some(DRINKS));
        assert_eq!(a("mung beans"), Some(GRAINS));
        assert_eq!(a("runner beans"), Some(PRODUCE));
        assert_eq!(a("navy beans"), Some(CANNED));
        // a longer name finds the specific food among its last words
        assert_eq!(a("Chinese preserved mustard greens"), Some(INTERNATIONAL));
        assert_eq!(a("homemade chili oil"), Some(INTERNATIONAL));
        // first words: "dried" and "fresh"
        assert_eq!(a("dried basil leaves"), Some(SPICES));
        assert_eq!(a("dried crushed rosemary"), Some(SPICES));
        assert_eq!(a("dried bay leaf"), Some(SPICES));
        assert_eq!(a("fresh coriander"), Some(PRODUCE));
        assert_eq!(a("coriander"), Some(SPICES));
        assert_eq!(a("fresh oregano"), Some(PRODUCE));
        assert_eq!(a("oregano"), Some(SPICES));
        assert_eq!(a("dried porcini"), Some(INTERNATIONAL));
        assert_eq!(a("dried ancho chiles"), Some(INTERNATIONAL));
        assert_eq!(a("dried chickpeas"), Some(GRAINS));
        assert_eq!(a("dried apricots"), Some(BAKING));
    }

    #[test]
    fn foods_the_rules_leave_to_the_model() {
        // the tests of the model's aisles (tests/shopping_recipes.rs) need this one unknown
        assert_eq!(a("yuzu kosho"), None);
        // the last word says too little
        for food in ["hummus", "guacamole", "chili", "curry", "pineapple chunks", "puff paste"] {
            assert_eq!(a(food), None, "{food}");
        }
    }
}
