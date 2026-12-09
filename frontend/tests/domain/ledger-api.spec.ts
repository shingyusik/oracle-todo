import { afterEach, describe, expect, it, vi } from "vitest";

import { ledgerApi } from "@/features/ledger/api/ledger-api";
import { defaultLedgerTableSettings } from "@/features/ledger/model/ledger-table-views";

afterEach(() => vi.unstubAllGlobals());

describe("ledger table API", () => {
  it("posts one strict server-side table page and parses occurrence rows", async () => {
    const fetchMock = vi.fn().mockResolvedValue(response({
      items: [{
        key: "0:entry-1",
        group_key: null,
        group_label: null,
        record: transactionRecord,
      }],
      next_offset: 50,
    }));
    vi.stubGlobal("fetch", fetchMock);
    const settings = defaultLedgerTableSettings("ledger.transactions");
    settings.filterRules = [{
      id: "content",
      field: "content",
      type: "text",
      operator: "contains",
      value: "Lunch",
    }];

    const page = await ledgerApi.queryTable(
      "ledger.transactions",
      settings,
      0,
      new Date(2026, 7, 21),
    );

    expect(fetchMock).toHaveBeenCalledWith(
      "/api/v1/ledger/table/query",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({
          scope: "ledger.transactions",
          offset: 0,
          limit: 50,
          filter_mode: "and",
          filters: [{ field: "content", operator: "contains", value: { text: "Lunch" } }],
          sorts: [{ field: "date", direction: "desc" }],
          group_by: "none",
          group_settings: {
            sort: "manual",
            hide_empty: true,
            manual_order: [],
            hidden_group_keys: [],
          },
          context: { reference_date: "2026-08-21" },
        }),
      }),
    );
    expect(page.nextOffset).toBe(50);
    expect(page.items[0]).toMatchObject({
      key: "0:entry-1",
      groupKey: null,
      groupLabel: null,
      scope: "ledger.transactions",
      record: { id: "entry-1", content: "Lunch" },
    });
  });

  it("uses compact scope lookups instead of draining legacy lists", async () => {
    const fetchMock = vi.fn().mockResolvedValue(response({
      accounts: [{ id: "account-cash", label: "Cash" }],
      categories: [{ id: "category-food", label: "Food" }],
      currencies: [{ id: "currency-krw", label: "KRW" }],
    }));
    vi.stubGlobal("fetch", fetchMock);

    await expect(ledgerApi.tableLookups("ledger.transactions")).resolves.toEqual({
      accounts: [{ id: "account-cash", label: "Cash" }],
      categories: [{ id: "category-food", label: "Food" }],
      currencies: [{ id: "currency-krw", label: "KRW" }],
    });
    expect(fetchMock).toHaveBeenCalledWith(
      "/api/v1/ledger/table/lookups?scope=ledger.transactions",
      expect.objectContaining({ credentials: "same-origin" }),
    );
  });
});

const transactionRecord = {
  id: "entry-1",
  archive_entry_id: "entry-1",
  detail_entry: {
    entry: {
      id: "entry-1",
      date: "2026-08-21",
      written_at: "2026-08-21T00:00:00Z",
      content: "Lunch",
      transaction_category_id: "category-food",
      account_id: "account-cash",
      entry_type: "expense",
      amount: 12000,
      currency_id: "currency-krw",
      transfer_group_id: null,
      source: "ui",
      notes: null,
      created_at: "2026-08-21T00:00:00Z",
      updated_at: "2026-08-21T00:00:00Z",
      deleted_at: null,
    },
    account_name: "Cash",
    category_name: "Food",
    currency_code: "KRW",
  },
  transfer_entry: null,
  kind: "expense",
  date: "2026-08-21",
  content: "Lunch",
  account_ids: ["account-cash"],
  account_labels: ["Cash"],
  account_label: "Cash",
  category_id: "category-food",
  category_label: "Food",
  amount_minor: 12000,
  currency_id: "currency-krw",
  currency_code: "KRW",
  decimal_places: 0,
  updated_at: "2026-08-21T00:00:00Z",
};

function response(body: unknown) {
  return new Response(JSON.stringify(body), { headers: { "content-type": "application/json" } });
}


it("reads the changed account balance by ID even when account names repeat", async () => {
  const fetchMock = vi.fn().mockResolvedValue(response({
    account: { id: "duplicate-51", name: "Wallet", category_id: "cash", currency_id: "krw",
      opening_balance: 2500, active: true },
    currency_code: "KRW", decimal_places: 0, current_balance_minor: 3500,
  }));
  vi.stubGlobal("fetch", fetchMock);
  const balance = await ledgerApi.getAccountBalance("duplicate-51");
  expect(fetchMock).toHaveBeenCalledWith("/api/v1/ledger/accounts/duplicate-51/balance", expect.anything());
  expect(balance.currentBalanceMinor).toBe(3500);
});

it("decodes a single entry from the canonical EntryView response", async () => {
  const fetchMock = vi.fn().mockResolvedValue(response(transactionRecord.detail_entry));
  vi.stubGlobal("fetch", fetchMock);
  const entry = await ledgerApi.getEntry("entry-1");
  expect(fetchMock).toHaveBeenCalledWith("/api/v1/ledger/entries/entry-1", expect.anything());
  expect(entry).toMatchObject({ id: "entry-1", content: "Lunch", deletedAt: null });
});

describe("account purpose", () => {
  const wireAccount = {
    id: "account-1", name: "Wallet", category_id: "cash", currency_id: "krw",
    opening_balance: 0, active: true,
  };

  it("maps a returned purpose and treats a missing or null purpose as null", async () => {
    const fetchMock = vi.fn()
      .mockResolvedValueOnce(response({ ...wireAccount, purpose: "Lunch money" }))
      .mockResolvedValueOnce(response({ ...wireAccount, purpose: null }))
      .mockResolvedValueOnce(response(wireAccount));
    vi.stubGlobal("fetch", fetchMock);

    expect((await ledgerApi.updateAccount("account-1", { purpose: "Lunch money" })).purpose)
      .toBe("Lunch money");
    expect((await ledgerApi.updateAccount("account-1", { purpose: null })).purpose).toBeNull();
    expect((await ledgerApi.updateAccount("account-1", { name: "Wallet" })).purpose).toBeNull();

    expect(JSON.parse(fetchMock.mock.calls[0][1].body)).toEqual({ purpose: "Lunch money" });
    expect(JSON.parse(fetchMock.mock.calls[1][1].body)).toEqual({ purpose: null });
    expect(JSON.parse(fetchMock.mock.calls[2][1].body)).toEqual({ name: "Wallet" });
  });

  it("sends purpose on create only when provided", async () => {
    const fetchMock = vi.fn()
      .mockImplementation(async () => response({ ...wireAccount, purpose: "Groceries" }));
    vi.stubGlobal("fetch", fetchMock);
    const base = { name: "Wallet", category: "cash", currency: "krw", openingBalance: "0" };

    await ledgerApi.createAccount({ ...base, purpose: "Groceries" });
    await ledgerApi.createAccount(base);

    expect(JSON.parse(fetchMock.mock.calls[0][1].body)).toEqual({
      name: "Wallet", category: "cash", currency: "krw", opening_balance: "0", purpose: "Groceries",
    });
    expect(JSON.parse(fetchMock.mock.calls[1][1].body)).toEqual({
      name: "Wallet", category: "cash", currency: "krw", opening_balance: "0",
    });
  });

  it("rejects a non-string purpose at the boundary", async () => {
    vi.stubGlobal("fetch", vi.fn().mockResolvedValue(response({ ...wireAccount, purpose: 7 })));
    await expect(ledgerApi.updateAccount("account-1", { name: "Wallet" })).rejects.toThrow(/purpose/);
  });
});
