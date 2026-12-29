import type { DbContext } from "../db/helpers";
import { forbidden, unprocessable } from "../errors";
import type { PublicMember } from "./members";
import { cleanText, FRENCH_COLLATOR, isGenericId, isUuid, recipeKey, recipeName } from "./text";

export const UNCLASSIFIED = "Non classée";
const MAX_INVENTORY_LENGTH = 262_144;
const BLUEPRINTS_WIKI_URL = "https://api.star-citizen.wiki/api/blueprints?page%5Bsize%5D=200";
const COMPONENT_CLASSES = ["civilian", "competition", "industrial", "military", "stealth"];
const GRADED_COMPONENT_TYPES = new Set(["Cooler", "PowerPlant", "QuantumDrive", "Radar", "Shield"]);

export interface SharedBlueprint {
  category: string;
  name: string;
  count: number;
  holders: string;
  holder_ids: string[];
}

export interface BlueprintImportResult {
  player: string;
  added: number;
  existing: number;
  wishlist_removed: number;
}

export interface BlueprintWish {
  id: string;
  blueprint_uuid: string;
  name: string;
  category: string;
  owner_id: string;
  owner_name: string;
}

interface BlueprintRow {
  [key: string]: string | number | null | ArrayBuffer;
  recipe_key: string;
  name: string;
  category: string;
}

interface HolderRow {
  [key: string]: string | number | null | ArrayBuffer;
  recipe_key: string;
  member_id: string | null;
  holder_name: string;
}

interface WishRow {
  [key: string]: string | number | null | ArrayBuffer;
  id: string;
  owner_id: string;
  owner_name: string;
  blueprint_uuid: string;
  name: string;
  category: string;
}

export function listBlueprints(db: DbContext): SharedBlueprint[] {
  const recipes = db.all<BlueprintRow>("SELECT * FROM blueprints");
  const holders = db.all<HolderRow>(
    `SELECT h.recipe_key, h.member_id, COALESCE(m.handle, h.holder_name) AS holder_name
     FROM blueprint_holders h LEFT JOIN members m ON m.id = h.member_id`
  );
  const holdersByRecipe = new Map<string, HolderRow[]>();
  for (const h of holders) {
    const list = holdersByRecipe.get(h.recipe_key) ?? [];
    list.push(h);
    holdersByRecipe.set(h.recipe_key, list);
  }

  const rows: SharedBlueprint[] = [];
  for (const recipe of recipes) {
    const owners = (holdersByRecipe.get(recipe.recipe_key) ?? [])
      .sort((a, b) => FRENCH_COLLATOR.compare(a.holder_name, b.holder_name));
    const names = owners.map(h => h.holder_name);
    if (names.length === 0) continue;
    rows.push({
      category: recipe.category || UNCLASSIFIED,
      name: recipe.name,
      count: names.length,
      holders: names.join(", "),
      holder_ids: owners.flatMap(h => h.member_id ? [h.member_id] : []),
    });
  }

  rows.sort(
    (a, b) =>
      FRENCH_COLLATOR.compare(a.category, b.category) ||
      FRENCH_COLLATOR.compare(a.name, b.name)
  );
  return rows;
}

export interface BlueprintImportOutcome {
  result: BlueprintImportResult;
  unlockedWishlistByOwner: Map<string, string[]>;
}

export function importBlueprints(
  db: DbContext,
  member: PublicMember,
  body: Record<string, unknown>
): BlueprintImportOutcome {
  const { version, blueprints } = body;
  if (version !== 2 || !Array.isArray(blueprints) || blueprints.length === 0) {
    throw unprocessable("Format d’inventaire Blueprints invalide.");
  }
  const player = cleanText(member.handle, 100, true);
  if (player.includes(",")) {
    throw unprocessable("Le pseudo ne peut pas contenir de virgule.");
  }
  if (JSON.stringify({ version, player, blueprints }).length > MAX_INVENTORY_LENGTH) {
    throw unprocessable("Inventaire Blueprints trop volumineux.");
  }

  const batch = new Map<string, { name: string; category: string }>();
  for (const entry of blueprints) {
    if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
      throw unprocessable("Recette invalide.");
    }
    const raw = entry as Record<string, unknown>;
    const name = cleanText(recipeName(cleanText(raw.name, 240, true)), 240, true);
    const category = cleanText(raw.category ?? "", 120, false);
    const key = recipeKey(name);
    if (!batch.has(key) || (category && !batch.get(key)!.category)) {
      batch.set(key, { name, category });
    }
  }


  return db.transaction(() => {
    let added = 0;
    const newlyAddedKeys = new Map<string, string>();

    for (const [key, entry] of batch) {
      const existing = db.one<BlueprintRow>(
        "SELECT * FROM blueprints WHERE recipe_key = ?",
        key
      );
      if (!existing) {
        db.run(
          "INSERT INTO blueprints (recipe_key, name, category) VALUES (?, ?, ?)",
          key,
          entry.name,
          entry.category || UNCLASSIFIED
        );
      } else if (
        entry.category &&
        entry.category !== UNCLASSIFIED &&
        existing.category !== entry.category
      ) {
        db.run(
          "UPDATE blueprints SET category = ? WHERE recipe_key = ?",
          entry.category,
          key
        );
      }

      const existingHolder = db.one<HolderRow>(
        "SELECT * FROM blueprint_holders WHERE recipe_key = ? AND member_id = ?",
        key,
        member.id
      );
      if (!existingHolder) {
        db.run(
          "INSERT INTO blueprint_holders (recipe_key, member_id, holder_name) VALUES (?, ?, ?)",
          key,
          member.id,
          player
        );
        added++;
        newlyAddedKeys.set(key, existing?.name ?? entry.name);
      }
    }

    const wishes = db.all<WishRow>(
      "SELECT * FROM blueprint_wishlist WHERE owner_id = ?",
      member.id
    );
    let wishlistRemoved = 0;
    for (const wish of wishes) {
      if (batch.has(recipeKey(wish.name))) {
        db.run("DELETE FROM blueprint_wishlist WHERE id = ?", wish.id);
        wishlistRemoved++;
      }
    }

    // Find other corporation members who had any newly unlocked blueprint on their wishlist.
    const unlockedWishlistByOwner = new Map<string, string[]>();
    if (newlyAddedKeys.size > 0) {
      const otherWishes = db.all<WishRow>(
        "SELECT * FROM blueprint_wishlist WHERE owner_id != ?",
        member.id
      );
      for (const wish of otherWishes) {
        const key = recipeKey(wish.name);
        const unlockedName = newlyAddedKeys.get(key);
        if (!unlockedName) continue;
        let list = unlockedWishlistByOwner.get(wish.owner_id);
        if (!list) {
          list = [];
          unlockedWishlistByOwner.set(wish.owner_id, list);
        }
        if (!list.includes(unlockedName)) {
          list.push(unlockedName);
        }
      }
    }

    return {
      result: {
        player,
        added,
        existing: batch.size - added,
        wishlist_removed: wishlistRemoved,
      },
      unlockedWishlistByOwner,
    };
  });
}

export function listBlueprintWishlist(db: DbContext): BlueprintWish[] {
  return db.all<WishRow>("SELECT * FROM blueprint_wishlist").map((row) => ({
    id: row.id,
    blueprint_uuid: row.blueprint_uuid,
    name: row.name,
    category: row.category,
    owner_id: row.owner_id,
    owner_name: row.owner_name,
  }));
}

export function addBlueprintWish(
  db: DbContext,
  member: PublicMember,
  body: Record<string, unknown>
): { created: boolean; wish: BlueprintWish } {
  const { blueprint_uuid, name, category } = body;
  if (!isUuid(blueprint_uuid)) {
    throw unprocessable("Blueprint invalide.", "wishlist_invalid");
  }
  const uuid = blueprint_uuid.toLowerCase();
  let blueprintName: string;
  let blueprintCategory: string;
  try {
    blueprintName = cleanText(name, 240, true);
    blueprintCategory = cleanText(category ?? "", 120, false);
  } catch (error) {
    throw unprocessable(
      error instanceof Error ? error.message : "Blueprint invalide.",
      "wishlist_invalid"
    );
  }

  return db.transaction(() => {
    const existing = db.one<WishRow>(
      "SELECT * FROM blueprint_wishlist WHERE owner_id = ? AND blueprint_uuid = ?",
      member.id,
      uuid
    );
    if (existing) {
      return {
        created: false,
        wish: {
          id: existing.id,
          blueprint_uuid: existing.blueprint_uuid,
          name: existing.name,
          category: existing.category,
          owner_id: existing.owner_id,
          owner_name: existing.owner_name,
        },
      };
    }

    const id = "wish_" + crypto.randomUUID();
    db.run(
      `INSERT INTO blueprint_wishlist (id, owner_id, owner_name, blueprint_uuid, name, category)
       VALUES (?, ?, ?, ?, ?, ?)`,
      id,
      member.id,
      member.display_name,
      uuid,
      blueprintName,
      blueprintCategory
    );

    return {
      created: true,
      wish: {
        id,
        blueprint_uuid: uuid,
        name: blueprintName,
        category: blueprintCategory,
        owner_id: member.id,
        owner_name: member.display_name,
      },
    };
  });
}

export function deleteBlueprintWish(db: DbContext, member: PublicMember, id: string): void {
  if (!isGenericId(id)) {
    throw unprocessable("Identifiant invalide.");
  }
  db.transaction(() => {
    const wish = db.one<WishRow>("SELECT * FROM blueprint_wishlist WHERE id = ?", id);
    if (!wish) return;
    if (wish.owner_id !== member.id) {
      throw forbidden();
    }
    db.run("DELETE FROM blueprint_wishlist WHERE id = ?", id);
  });
}

export interface WikiBlueprintReference {
  names: Map<string, string>;
  aliases: Map<string, string>;
  categories: Map<string, string>;
}

export async function fetchWikiBlueprintReference(
  fetchImpl: typeof fetch = fetch
): Promise<WikiBlueprintReference> {
  const names = new Map<string, string>();
  const aliases = new Map<string, string>();
  const categories = new Map<string, string>();
  const visited = new Set<string>();

  function register(index: Map<string, string>, key: string, value: string) {
    if (!index.has(key)) index.set(key, value);
    else if (index.get(key) !== value) index.set(key, "");
  }

  let url: string | null = BLUEPRINTS_WIKI_URL;
  while (url) {
    if (!/^https:\/\/api\.star-citizen\.wiki\/api\/blueprints\?/u.test(url) || visited.has(url)) {
      throw unprocessable("Pagination invalide dans le référentiel de blueprints.");
    }
    visited.add(url);
    const response = await fetchImpl(url, { headers: { Accept: "application/json" } });
    if (!response.ok) {
      throw unprocessable(`Le Wiki Star Citizen a renvoyé HTTP ${response.status}.`);
    }
    const page = (await response.json()) as {
      data: Array<{
        output_name?: string;
        output?: { type?: string; type_label?: string; grade?: number | string };
      }>;
      links?: { next?: string | null };
    };

    for (const bp of page.data ?? []) {
      const name = bp.output_name;
      const category = bp.output?.type_label;
      if (!name) continue;
      const key = recipeKey(name);
      if (!names.has(key)) names.set(key, cleanText(recipeName(name), 240, true));
      if (!category) continue;
      register(categories, key, category);
      const grade = String(bp.output?.grade ?? "");
      if (bp.output?.type && GRADED_COMPONENT_TYPES.has(bp.output.type) && /^[1-4]$/u.test(grade)) {
        const letter = "abcd"[Number(grade) - 1];
        for (const componentClass of COMPONENT_CLASSES) {
          const alias = `${key} ${componentClass} ${letter}`;
          register(aliases, alias, key);
        }
      }
    }
    url = page.links?.next ?? null;
    // The Wiki sometimes repeats the current page before the requested next page.
    if (url && /^https:\/\/api\.star-citizen\.wiki\/api\/blueprints\?/u.test(url)) {
      const next = new URL(url);
      const numbers = next.searchParams.getAll("page[number]");
      if (numbers.length > 1) {
        next.searchParams.delete("page[number]");
        next.searchParams.append("page[number]", numbers[numbers.length - 1]!);
        url = next.toString();
      }
    }
  }

  if (names.size === 0) {
    throw unprocessable("Le référentiel de blueprints est vide.");
  }
  return { names, aliases, categories };
}

export function applyBlueprintNormalization(
  db: DbContext,
  reference: WikiBlueprintReference
): { renamed: number; total: number } {
  return db.transaction(() => {
    const recipes = db.all<BlueprintRow>("SELECT * FROM blueprints");
    const holders = db.all<HolderRow>("SELECT * FROM blueprint_holders");

    const holdersByKey = new Map<string, Map<string, HolderRow>>();
    for (const h of holders) {
      let map = holdersByKey.get(h.recipe_key);
      if (!map) {
        map = new Map();
        holdersByKey.set(h.recipe_key, map);
      }
      map.set(h.member_id ? "id:" + h.member_id : "name:" + h.holder_name.toLowerCase(), h);
    }

    let renamed = 0;
    const merged = new Map<
      string,
      { name: string; category: string; holders: Map<string, HolderRow> }
    >();

    for (const r of recipes) {
      const key = recipeKey(r.name);
      const canonicalKey = reference.names.has(key) ? key : reference.aliases.get(key);
      const canonicalName = canonicalKey ? reference.names.get(canonicalKey) : undefined;
      const targetName = canonicalName ?? r.name;
      const targetKey = canonicalName ? canonicalKey! : r.recipe_key;
      const targetCategory =
        (canonicalName ? reference.categories.get(canonicalKey!) : undefined) ||
        r.category ||
        UNCLASSIFIED;
      if (canonicalName && canonicalName !== r.name) {
        renamed++;
      }

      let entry = merged.get(targetKey);
      if (!entry) {
        entry = { name: targetName, category: targetCategory, holders: new Map() };
        merged.set(targetKey, entry);
      } else if (targetCategory && targetCategory !== UNCLASSIFIED) {
        entry.category = targetCategory;
      }

      for (const [hk, hn] of holdersByKey.get(r.recipe_key) ?? []) {
        if (!entry.holders.has(hk)) entry.holders.set(hk, hn);
      }
    }

    if (renamed > 0) {
      db.run("DELETE FROM blueprint_holders");
      db.run("DELETE FROM blueprints");
      for (const [key, entry] of merged) {
        if (entry.holders.size === 0) continue;
        db.run(
          "INSERT INTO blueprints (recipe_key, name, category) VALUES (?, ?, ?)",
          key,
          entry.name,
          entry.category || UNCLASSIFIED
        );
        for (const holder of entry.holders.values()) {
          db.run(
            "INSERT INTO blueprint_holders (recipe_key, member_id, holder_name) VALUES (?, ?, ?)",
            key,
            holder.member_id,
            holder.holder_name
          );
        }
      }
    }

    return { renamed, total: merged.size };
  });
}
