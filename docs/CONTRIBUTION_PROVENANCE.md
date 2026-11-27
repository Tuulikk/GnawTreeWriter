# Bidragsursprung — attribut- och regionstesterna

**Syfte:** dokumentera vem som bidrog med vad, utan att skriva om pushad historik
(ägarens direktiv 2026-11-27 punkt 5).

---

## Vad som hände

Under utredningen av en trunkerad `src/mcp/mod.rs` använde jag
`git add`/`git add -A` för att committa mitt eget arbete. I commit **`997740d`**
(`fix(core,parser): root addressability, honest validate, B2 baseline guard`) följde
filen `tests/attached_attributes_region.rs` (171 rader, 4 tester) med — **den var
inte min**.

Den testar samma klass som jag utredde (attribut och doc-kommentarer ligger utanför
item-noden i tree-sitter), men den är skriven av en annan agent i samma repo.

## Vad som är bevarat

Verifierat 2026-11-27:

| Tillgång | Status |
|---|---|
| `tests/attached_attributes_region.rs` (171 rader) | ✅ finns, 4/4 tester gröna |
| `docs/TESTING.md` (deras ändring) | ✅ i commit `997740d` |
| `src/core/mod.rs` region-/attributlogik (`region_start_line`, `doc_block_start_line`, `check_duplicate_attribute_above`) | ✅ finns och används |
| `src/parser/mod.rs` (deras ändring) | ✅ finns |

Alla fyra testerna körs och passerar:

```
test slot_insert_never_splits_an_item_from_its_derives ... ok
test slot_insert_between_plain_siblings_is_unchanged ... ok
test edit_that_redeclares_attributes_replaces_the_old_attached_block ... ok
test an_attribute_separated_by_a_blank_line_is_not_swallowed ... ok
```

**Ingen förändring har gått förlorad.** Felet var att filen committades under mitt
meddelande, inte att den skadades.

## Varför historiken inte skrivs om

Ägarens direktiv: *"Skriv inte om redan pushad historik för att korrigera vem som
bidrog med attribut-testerna."*

Skälet är praktiskt: en omskrivning av `997740d` skulle kräva force-push och göra
alla kloner divergenta — för en **attributionsfråga**, inte för ett innehållsfel.
Attributionen löses bättre här, i en fil som kan läsas, än genom att ändra SHA:er
som andra redan byggt på.

## Vad som skulle förhindra upprepning

Detta är ett konkret användningsfall för **GnawRelay** (separat projekt, initierat
2026-11-27): arbetsdeklarationer och ansvar mellan parallella agenter. GTW ska inte
bygga ett eget sambandssystem för det.

På GTW-nivå finns redan en dellösning: **`git add -A` är den operativa risken**.
Rekommendationen i `AGENTS.md` bör vara att stagea namngivna filer, inte allt, när
flera agenter arbetar i samma träd. Det är en vana, inte en mekanism — och
mekanismen hör i GnawRelay.
