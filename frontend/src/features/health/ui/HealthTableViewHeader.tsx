import React from "react";
import {
  IconPlus as Plus,
  IconTrash as Trash2,
} from "@tabler/icons-react";

import { healthApi } from "@/features/health/api/health-api";
import type { HealthController } from "@/features/health/hooks/useHealthController";
import {
  healthFilterFieldsForScope,
  healthGroupOptionsForScope,
  healthSortFieldsForScope,
  healthTableViewSettingsAdapter,
  type HealthTableScopeId,
} from "@/features/health/model/health-table-views";
import {
  TableViewActivePills,
  TableViewControls,
  type Option,
  type TableViewControlsAdapter,
} from "@/features/workbench/ui/TableViewControls";
import { PageTitleRow } from "@/features/workbench/ui/PageTitleRow";
import { TableViewTabs } from "@/features/workbench/ui/TableViewTabs";

const empty = {
  tags: [], areas: [], projects: [], currencies: [], routines: [], statuses: [],
  priorities: [], horizons: [], parents: [], materializationPolicies: [], participants: [],
};

export function HealthTableViewHeader({
  controller, scope, title, headingId, fieldLabels, fieldOptions,
  onAdd, addButtonRef, onArchiveSelected, archiveButtonRef, archiveDisabled,
}: {
  controller: HealthController;
  scope: HealthTableScopeId;
  title: string;
  headingId: string;
  fieldLabels: TableViewControlsAdapter["fieldLabels"];
  fieldOptions: Partial<Record<string, Option<string>[]>>;
  onAdd(): void;
  addButtonRef: React.RefObject<HTMLButtonElement>;
  onArchiveSelected(): void;
  archiveButtonRef: React.RefObject<HTMLButtonElement>;
  archiveDisabled: boolean;
}) {
  const settings = controller.tableSettings(scope);
  const lookupTags = (controller.state.tableLookups?.[scope]?.tags ?? [])
    .map(({ id, label }) => ({ value: id, label }));
  const adapter: TableViewControlsAdapter = {
    scopeId: scope,
    title,
    settings,
    filterFields: healthFilterFieldsForScope(scope),
    fieldLabels,
    sortFields: healthSortFieldsForScope(scope),
    groupOptions: [...healthGroupOptionsForScope(scope)],
    candidates: [],
    groupCandidatesKey: String(controller.tablePage(scope).generation),
    filterOptions: { tags: lookupTags, daily: { ...empty, tags: lookupTags }, fieldOptions },
    activeControlsAriaLabel: `Active ${title} controls`,
    dropdownIdPrefix: "health",
    isDefaultSort: (rules) => JSON.stringify(rules) === JSON.stringify(
      healthTableViewSettingsAdapter.defaultSettings(scope).sortRules,
    ),
    update: (updater) => controller.updateTableSettings(scope, updater),
    loadGroupCandidates: () => healthApi.tableGroups(scope, { ...settings, filterRules: [], sortRules: healthTableViewSettingsAdapter.defaultSettings(scope).sortRules }),
  };
  const noun = title.toLowerCase();
  const addLabel = `Add ${noun} entry`;
  const archiveLabel = `Archive selected ${noun} entries`;
  return (
    <header className="workspace-table-header">
      <PageTitleRow title={title} headingId={headingId} />
      <div className="workspace-table-header-row ledger-table-header-row">
        <TableViewTabs
          scopeId={scope}
          title={title}
          controller={{
            tabs: controller.tableTabs(scope),
            isDirty: controller.tableIsDirty(scope),
            select: (id) => controller.selectTableTab(scope, id),
            save: () => controller.saveTableTab(scope),
            create: (name) => controller.createTableTab(scope, name),
            rename: (id, name) => controller.renameTableTab(scope, id, name),
            requestDelete: (id) => controller.requestDeleteTableTab(scope, id),
          }}
        />
        <div className="workspace-table-header-actions">
          <TableViewControls adapter={adapter} />
          <button ref={addButtonRef} className="items-toolbar-button button-primary" type="button"
            aria-label={addLabel} title={addLabel} aria-haspopup="dialog" onClick={onAdd}>
            <Plus size={16} aria-hidden="true" />
          </button>
          <button ref={archiveButtonRef} className="items-toolbar-button" type="button"
            aria-label={archiveLabel} title={archiveLabel} disabled={archiveDisabled}
            onClick={onArchiveSelected}>
            <Trash2 size={16} aria-hidden="true" />
          </button>
        </div>
      </div>
      <TableViewActivePills adapter={adapter} />
    </header>
  );
}
