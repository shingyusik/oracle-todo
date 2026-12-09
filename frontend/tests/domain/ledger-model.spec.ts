import { afterEach, describe, expect, it, vi } from "vitest";
import { webcrypto } from "node:crypto";

import { ledgerApi } from "@/features/ledger/api/ledger-api";
import {
  mapAccountBalance,
  mapCurrency,
  mapLedgerEntry,
  mapLedgerTablePage,
  mapPage,
} from "@/features/ledger/model/ledger-model";

afterEach(() => vi.unstubAllGlobals());

const entry = {
  id: "entry-1",
  date: "2026-07-31",
  written_at: "2026-07-31T01:00:00Z",
  content: "Lunch",
  transaction_category_id: "category-1",
  account_id: "account-1",
  entry_type: "expense",
  amount: 12000,
  currency_id: "currency-1",
  transfer_group_id: null,
  source: "api",
  notes: null,
  created_at: "2026-07-31T01:00:00Z",
  updated_at: "2026-07-31T01:00:00Z",
  deleted_at: null,
};

function transferInput(content: string) {
  return {
    date: "2026-07-31",
    writtenAt: "2026-07-31T01:00:00Z",
    content,
    fromAccount: "Wallet",
    toAccount: "Bank",
    amount: "1000",
    currency: "KRW",
  };
}

function transferResponse() {
  const outEntry = {
    entry: {
      ...entry,
      id: "out-1",
      content: "Move",
      transaction_category_id: null,
      entry_type: "transfer_out",
      transfer_group_id: "transfer-1",
    },
    account_name: "Wallet",
    category_name: null,
    currency_code: "KRW",
  };
  return {
    transfer_group_id: "transfer-1",
    out_entry: outEntry,
    in_entry: {
      ...outEntry,
      entry: {
        ...outEntry.entry,
        id: "in-1",
        account_id: "account-2",
        entry_type: "transfer_in",
      },
      account_name: "Bank",
    },
    amount_minor: 1000,
    currency_code: "KRW",
    from_account_name: "Wallet",
    to_account_name: "Bank",
  };
}

function stubCrypto() {
  let next = 0;
  const randomUUID = vi.fn(() =>
    `00000000-0000-4000-8000-${String(++next).padStart(12, "0")}`);
  vi.stubGlobal("crypto", { subtle: webcrypto.subtle, randomUUID });
  return randomUUID;
}

describe("Ledger wire boundary", () => {
  it("maps a root category with no parent label", () => {
    const mapped = mapLedgerTablePage({
      items: [{
        key: "category-root",
        group_key: null,
        group_label: null,
        record: {
          id: "category-root",
          category: {
            id: "category-root",
            name: "Food",
            parent_id: null,
            kind: "expense",
            active: true,
          },
          name: "Food",
          kind: "expense",
          kind_label: "Expense",
          parent_id: null,
          parent_label: "",
        },
      }],
      next_offset: null,
    }, "ledger.categories");

    expect(mapped.items[0]?.record).toMatchObject({
      parentId: null,
      parentLabel: "No parent",
    });
  });

  it("maps exact minor-unit entry fields", () => {
    expect(mapLedgerEntry(entry)).toMatchObject({
      writtenAt: "2026-07-31T01:00:00Z",
      entryType: "expense",
      amountMinor: 12000,
      currencyId: "currency-1",
    });
  });

  it("maps account-balance precision only from the supported integer range", () => {
    const balance = {
      account: {
        id: "account-1",
        name: "Dollar card",
        category_id: "category-1",
        currency_id: "currency-usd",
        opening_balance: 1_234,
        active: true,
      },
      currency_code: "USD",
      decimal_places: 2,
      current_balance_minor: 5_678,
    };

    expect(mapAccountBalance(balance)).toMatchObject({
      currencyCode: "USD",
      decimalPlaces: 2,
      currentBalanceMinor: 5_678,
    });
    for (const decimalPlaces of [-1, 19, 1.5, "2", undefined]) {
      expect(() => mapAccountBalance({ ...balance, decimal_places: decimalPlaces }))
        .toThrow(/decimal_places/);
    }
  });

  it("rejects unsafe integer money at the boundary", () => {
    expect(() => mapLedgerEntry({ ...entry, amount: Number.MAX_SAFE_INTEGER + 1 }))
      .toThrow(/amount/);
    expect(() => mapLedgerEntry({ ...entry, amount: 0 })).toThrow(/amount/);
    expect(() => mapLedgerEntry({ ...entry, amount: -1 })).toThrow(/amount/);
  });

  it("rejects impossible unsigned and precision values", () => {
    expect(() => mapCurrency({
      id: "currency-1", code: "KRW", name: "Won", symbol: "₩",
      decimal_places: 19, active: true,
    })).toThrow(/decimal_places/);
    expect(() => mapPage({ items: [], next_offset: -1 }, mapLedgerEntry)).toThrow(/next_offset/);
  });

  it("builds encoded queries while preserving false and zero", async () => {
    const fetchMock = vi.fn().mockResolvedValue(new Response(JSON.stringify({
      items: [], next_offset: null,
    }), { headers: { "content-type": "application/json" } }));
    vi.stubGlobal("fetch", fetchMock);

    await ledgerApi.listEntries({ offset: 0, includeArchived: false, content: "a&b" });

    const [url] = fetchMock.mock.calls[0] as [string];
    expect(url).toBe("/api/v1/ledger/entries?offset=0&include_archived=false&content=a%26b");
  });

  it("reuses an internal operation key for equal retry values in a new object", async () => {
    const randomUUID = stubCrypto();
    const failed = vi.fn().mockRejectedValue(new TypeError("offline"));
    vi.stubGlobal("fetch", failed);

    await ledgerApi.createTransfer(transferInput("retry-equal")).catch(() => undefined);
    await ledgerApi.createTransfer(transferInput("retry-equal")).catch(() => undefined);

    expect(randomUUID).toHaveBeenCalledTimes(1);
    expect(failed.mock.calls.map(([, init]) => JSON.parse(String(init.body)).operation_key))
      .toEqual([
        "00000000-0000-4000-8000-000000000001",
        "00000000-0000-4000-8000-000000000001",
      ]);
  });

  it("shares an operation key across concurrent equal submissions", async () => {
    const randomUUID = stubCrypto();
    const failed = vi.fn().mockRejectedValue(new TypeError("offline"));
    vi.stubGlobal("fetch", failed);

    await Promise.allSettled([
      ledgerApi.createTransfer(transferInput("concurrent")),
      ledgerApi.createTransfer(transferInput("concurrent")),
    ]);

    expect(randomUUID).toHaveBeenCalledTimes(1);
    expect(failed.mock.calls.map(([, init]) => JSON.parse(String(init.body)).operation_key))
      .toEqual([
        "00000000-0000-4000-8000-000000000001",
        "00000000-0000-4000-8000-000000000001",
      ]);
  });

  it("clears a confirmed transfer so an intentional identical transfer gets a new key", async () => {
    const randomUUID = stubCrypto();
    const fetchMock = vi.fn().mockImplementation(() => Promise.resolve(new Response(
      JSON.stringify(transferResponse()),
      { status: 201, headers: { "content-type": "application/json" } },
    )));
    vi.stubGlobal("fetch", fetchMock);

    await ledgerApi.createTransfer(transferInput("confirmed"));
    await ledgerApi.createTransfer(transferInput("confirmed"));

    expect(randomUUID).toHaveBeenCalledTimes(2);
    expect(fetchMock.mock.calls.map(([, init]) => JSON.parse(String(init.body)).operation_key))
      .toEqual([
        "00000000-0000-4000-8000-000000000001",
        "00000000-0000-4000-8000-000000000002",
      ]);
  });

  it("uses different operation keys for different transfer payloads", async () => {
    const randomUUID = stubCrypto();
    vi.stubGlobal("fetch", vi.fn().mockRejectedValue(new TypeError("offline")));

    await ledgerApi.createTransfer(transferInput("different-a")).catch(() => undefined);
    await ledgerApi.createTransfer(transferInput("different-b")).catch(() => undefined);

    expect(randomUUID).toHaveBeenCalledTimes(2);
  });

  it("updates a transfer without sending creation-only metadata", async () => {
    const fetchMock = vi.fn().mockResolvedValue(new Response(
      JSON.stringify(transferResponse()),
      { headers: { "content-type": "application/json" } },
    ));
    vi.stubGlobal("fetch", fetchMock);

    await ledgerApi.updateTransfer("transfer/1", {
      date: "2026-08-15",
      content: "Move more",
      fromAccount: "Bank",
      toAccount: "Wallet",
      amount: "2500",
      currency: "KRW",
      notes: null,
    });

    const [url, init] = fetchMock.mock.calls[0] as [string, RequestInit];
    expect(url).toBe("/api/v1/ledger/transfers/transfer%2F1");
    expect(init.method).toBe("PATCH");
    expect(JSON.parse(String(init.body))).toEqual({
      date: "2026-08-15",
      content: "Move more",
      from_account: "Bank",
      to_account: "Wallet",
      amount: "2500",
      currency: "KRW",
      notes: null,
    });
  });

  it("bounds retained uncertain transfer keys with oldest-first eviction", async () => {
    const randomUUID = stubCrypto();
    vi.stubGlobal("fetch", vi.fn().mockRejectedValue(new TypeError("offline")));

    for (let index = 0; index < 65; index += 1) {
      await ledgerApi.createTransfer(transferInput(`bounded-${index}`)).catch(() => undefined);
    }
    await ledgerApi.createTransfer(transferInput("bounded-0")).catch(() => undefined);

    expect(randomUUID).toHaveBeenCalledTimes(66);
  });
});
