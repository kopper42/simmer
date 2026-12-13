//! Aisles (section 3.5): the default aisles in order, and a rule-based guess of a food's aisle.
//!
//! The guess, in order:
//!
//! 1. the food key in the built-in table [`FOODS`] (its names are made into food keys the same
//!    way);
//! 2. the first word: "frozen ..." is Frozen, "canned ..." or "tinned ..." is Soups & canned,
//!    "dried <herb>" is Spices;
//! 3. a shorter run of the key's last words in the table ("smoked salmon" finds "salmon",
//!    "ground beef" finds "beef");
//! 4. the last word ([`LAST_WORD`]): "... flour" is Baking, "... oil" and "... sauce" are
//!    Condiments & oils, "... stock" is Soups & canned, "... cheese" is Dairy & eggs, and so on.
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
        "onion", "red onion", "shallot", "garlic", "ginger", "fresh ginger", "potato", "sweet potato", "carrot", "celery", "celeriac", "leek",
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
    ]),
    (BAKERY, &[
        "bread", "white bread", "sandwich bread", "sourdough", "sourdough bread", "baguette", "ciabatta", "focaccia", "brioche",
        "challah", "rye bread", "whole wheat bread", "pita", "pita bread", "naan", "flatbread", "tortilla", "flour tortilla",
        "corn tortilla", "wrap", "bagel", "english muffin", "croissant", "hamburger bun", "hot dog bun", "bun", "roll", "dinner roll",
        "bread roll", "breadcrumbs", "panko", "croutons", "muffin", "pound cake", "ladyfingers", "pie crust", "pizza dough", "puff pastry",
        "phyllo", "filo pastry",
    ]),
    (MEAT, &[
        "chicken", "chicken breast", "chicken thigh", "chicken drumstick", "chicken wing", "whole chicken", "ground chicken", "turkey",
        "ground turkey", "turkey breast", "beef", "ground beef", "minced beef", "steak", "sirloin", "ribeye", "flank steak", "skirt steak",
        "brisket", "chuck roast", "beef chuck", "stew meat", "short ribs", "veal", "pork", "pork chop", "pork loin", "pork tenderloin",
        "pork shoulder", "pork butt", "pork belly", "ground pork", "ribs", "spare ribs", "baby back ribs", "ham", "bacon", "pancetta",
        "prosciutto", "salami", "pepperoni", "chorizo", "sausage", "italian sausage", "bratwurst", "hot dog", "lamb", "ground lamb",
        "lamb chop", "leg of lamb", "duck", "duck breast", "goat", "venison", "fish", "salmon", "salmon fillet", "smoked salmon", "cod",
        "haddock", "halibut", "tilapia", "trout", "tuna steak", "sea bass", "snapper", "mackerel", "sardines", "anchovies", "shrimp",
        "prawns", "scallops", "mussels", "clams", "oysters", "crab", "crab meat", "lobster", "squid", "calamari", "octopus",
        "white fish", "deli meat", "sliced turkey", "roast beef", "corned beef", "pastrami", "meatballs", "tofu", "tempeh", "seitan",
    ]),
    (DAIRY, &[
        "milk", "whole milk", "buttermilk", "cream", "heavy cream", "light cream", "half and half", "sour cream", "creme fraiche",
        "yogurt", "greek yogurt", "butter", "unsalted butter", "margarine", "ghee", "egg", "eggs", "egg whites", "egg yolks",
        "cheese", "cheddar", "mozzarella", "fresh mozzarella", "burrata", "parmesan", "pecorino", "feta", "goat cheese", "blue cheese",
        "gorgonzola", "brie", "camembert", "gruyere", "swiss cheese", "provolone", "monterey jack", "pepper jack", "colby", "havarti",
        "gouda", "halloumi", "paneer", "ricotta", "cottage cheese", "cream cheese", "mascarpone", "queso fresco", "cotija",
        "string cheese", "plant milk", "almond milk", "oat milk", "soy milk", "whipped cream", "custard", "pudding", "kefir", "quark",
    ]),
    (FROZEN, &[
        "ice cream", "frozen yogurt", "sorbet", "gelato", "ice", "ice cubes", "frozen pizza", "frozen fries", "french fries", "tater tots",
        "frozen vegetables", "frozen berries", "frozen fruit", "frozen spinach", "edamame", "frozen dumplings", "fish sticks",
        "frozen shrimp", "popsicles", "frozen waffles", "frozen pie crust",
    ]),
    (GRAINS, &[
        "pasta", "spaghetti", "linguine", "fettuccine", "tagliatelle", "pappardelle", "penne", "rigatoni", "fusilli", "farfalle",
        "macaroni", "elbow macaroni", "orzo", "lasagna", "lasagne sheets", "ravioli", "tortellini", "gnocchi", "egg noodles", "noodles",
        "rice noodles", "ramen noodles", "udon", "soba", "glass noodles", "vermicelli", "rice", "white rice", "brown rice",
        "basmati rice", "jasmine rice", "arborio rice", "wild rice", "sushi rice", "quinoa", "couscous", "bulgur", "barley",
        "pearl barley", "farro", "freekeh", "millet", "polenta", "grits", "oats", "rolled oats", "steel cut oats", "quick oats",
        "oatmeal", "cereal", "granola", "muesli", "cornflakes", "lentils", "dried lentils", "split peas", "dried chickpeas",
        "dried beans",
    ]),
    (CANNED, &[
        "stock", "broth", "chicken stock", "beef stock", "vegetable stock", "bouillon", "bouillon cube", "stock cube", "soup",
        "tomato soup", "cream of mushroom soup", "canned tomatoes", "crushed tomatoes", "diced tomatoes", "whole peeled tomatoes",
        "tomato sauce", "tomato paste", "tomato puree", "passata", "chickpeas", "cooked chickpeas", "black beans", "kidney beans",
        "cannellini beans", "white beans", "pinto beans", "navy beans", "baked beans", "refried beans", "cooked beans",
        "cooked lentils", "canned corn", "canned tuna", "tuna", "canned salmon", "canned pumpkin", "pumpkin puree", "evaporated milk",
        "condensed milk", "sweetened condensed milk", "coconut cream", "artichoke hearts", "roasted red peppers", "olives",
        "black olives", "kalamata olives", "capers", "pickles", "sauerkraut", "chipotle in adobo", "green chiles", "water chestnuts",
        "bamboo shoots", "canned fruit", "applesauce",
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
        "dried cranberries", "dates", "chopped dates", "dried apricots", "candied ginger", "graham cracker crumbs", "mini marshmallows",
        "marshmallows", "pie filling", "cake mix", "pudding mix", "meringue powder", "vital wheat gluten", "masa harina", "chia seeds",
        "flaxseed", "ground flaxseed", "poppy seeds",
    ]),
    (SPICES, &[
        "table salt", "kosher salt", "sea salt", "flaky sea salt", "black pepper", "peppercorns", "white pepper", "cinnamon",
        "ground cinnamon", "cinnamon stick", "cumin", "ground cumin", "cumin seeds", "coriander", "ground coriander", "coriander seeds",
        "paprika", "smoked paprika", "cayenne", "cayenne pepper", "chili powder", "chili flakes", "red pepper flakes", "turmeric",
        "ground ginger", "garlic powder", "onion powder", "curry powder", "garam masala", "nutmeg", "ground nutmeg", "cloves",
        "ground cloves", "allspice", "cardamom", "cardamom pods", "star anise", "fennel seeds", "mustard seeds", "mustard powder",
        "dried oregano", "dried basil", "dried thyme", "dried rosemary", "dried parsley", "dried dill", "italian seasoning",
        "herbes de provence", "dried bay leaves", "sumac", "za'atar", "five spice", "chinese five spice", "saffron", "celery salt",
        "celery seed", "garlic salt", "onion salt", "seasoning", "taco seasoning", "cajun seasoning", "old bay", "everything bagel seasoning",
        "msg", "nutritional yeast", "vanilla sugar",
    ]),
    (CONDIMENTS, &[
        "oil", "olive oil", "extra virgin olive oil", "vegetable oil", "canola oil", "sunflower oil", "coconut oil", "sesame oil",
        "toasted sesame oil", "avocado oil", "peanut oil", "cooking spray", "vinegar", "balsamic vinegar", "red wine vinegar",
        "white wine vinegar", "apple cider vinegar", "rice vinegar", "sherry vinegar", "ketchup", "mustard", "dijon mustard",
        "mayonnaise", "mayo", "aioli", "hot sauce", "sriracha", "tabasco", "worcestershire sauce", "bbq sauce", "barbecue sauce",
        "steak sauce", "salsa", "relish", "pickle relish", "horseradish", "salad dressing", "ranch dressing", "honey", "maple syrup",
        "agave syrup", "jam", "jelly", "marmalade", "peanut butter", "almond butter", "nutella", "tahini", "pesto", "marinara sauce",
        "pasta sauce", "alfredo sauce", "gravy", "soy sauce", "tamari",
    ]),
    (INTERNATIONAL, &[
        "fish sauce", "oyster sauce", "hoisin sauce", "teriyaki sauce", "sweet chili sauce", "chili garlic sauce", "gochujang",
        "gochugaru", "miso", "miso paste", "mirin", "sake", "rice wine", "shaoxing wine", "kimchi", "nori", "seaweed", "kombu",
        "wasabi", "pickled ginger", "curry paste", "red curry paste", "green curry paste", "coconut milk", "tamarind", "tamarind paste",
        "harissa", "ras el hanout", "preserved lemon", "pomegranate molasses", "rose water", "orange blossom water", "ghee",
        "paneer", "tortilla chips", "taco shells", "enchilada sauce", "refried beans", "chipotle", "adobo", "masa", "wonton wrappers",
        "dumpling wrappers", "rice paper", "spring roll wrappers", "panko breadcrumbs", "sambal oelek", "black bean sauce",
        "doubanjiang", "dashi",
    ]),
    (SNACKS, &[
        "chips", "potato chips", "crackers", "pretzels", "popcorn", "nuts", "almonds", "whole almonds", "sliced almonds",
        "slivered almonds", "walnuts", "chopped walnuts", "pecans", "chopped pecans", "hazelnuts", "cashews", "peanuts", "pistachios",
        "pine nuts", "macadamia nuts", "trail mix", "dried fruit", "granola bar", "cookies", "biscuits", "graham crackers",
        "rice cakes", "sunflower seeds", "pumpkin seeds", "sesame seeds", "candy", "gummies", "jerky", "nut butter",
    ]),
    (DRINKS, &[
        "water", "sparkling water", "soda water", "club soda", "tonic water", "soda", "cola", "ginger ale", "ginger beer", "juice",
        "orange juice", "apple juice", "cranberry juice", "lemonade", "coffee", "ground coffee", "coffee beans", "espresso",
        "instant coffee", "tea", "green tea", "black tea", "tea bags", "wine", "red wine", "white wine", "dry white wine", "beer",
        "cider", "champagne", "prosecco", "vodka", "rum", "gin", "tequila", "whiskey", "bourbon", "brandy", "cognac", "vermouth",
        "sherry", "port", "kombucha", "coconut water", "sports drink",
    ]),
    (HOUSEHOLD, &[
        "paper towels", "toilet paper", "tissues", "napkins", "aluminum foil", "foil", "plastic wrap", "cling film", "parchment paper",
        "baking paper", "wax paper", "zip bags", "freezer bags", "trash bags", "bin bags", "dish soap", "dishwasher tablets",
        "dishwasher detergent", "laundry detergent", "fabric softener", "sponges", "cleaning spray", "bleach", "hand soap", "soap",
        "shampoo", "conditioner", "toothpaste", "toothbrush", "deodorant", "batteries", "light bulbs", "candles", "matches",
        "toothpicks", "skewers", "cupcake liners", "muffin cups", "kitchen twine", "coffee filters", "charcoal", "pet food",
        "cat food", "dog food", "cat litter", "diapers", "wipes",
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
];

/// Herbs that are Spices when "dried".
const HERBS: &[&str] = &["basil", "oregano", "thyme", "rosemary", "sage", "parsley", "dill", "tarragon", "mint", "chive", "marjoram", "bay leaf", "cilantro", "coriander"];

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
            "dried" | "dry" if HERBS.contains(&rest.as_str()) => return Some(SPICES),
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
