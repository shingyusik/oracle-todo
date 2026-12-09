use serde::Serialize;
use time::{Date, Duration, Month};

use crate::application::error::{LedgerError, LedgerResult};
use crate::application::ports::{LedgerReadRepository, MonthlySummaryRecord};
use crate::application::service::LedgerService;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct YearMonth {
    year: i32,
    month: u8,
}

impl YearMonth {
    pub fn new(year: i32, month: u8) -> LedgerResult<Self> {
        Month::try_from(month).map_err(|_| LedgerError::Validation {
            field: "month",
            message: "month must be between 1 and 12".to_string(),
        })?;
        Ok(Self { year, month })
    }

    pub const fn year(self) -> i32 {
        self.year
    }

    pub const fn month(self) -> u8 {
        self.month
    }

    fn bounds(self) -> LedgerResult<(Date, Date)> {
        let month = Month::try_from(self.month).map_err(|_| LedgerError::Validation {
            field: "month",
            message: "month must be between 1 and 12".to_string(),
        })?;
        let start = Date::from_calendar_date(self.year, month, 1).map_err(|error| {
            LedgerError::Validation {
                field: "month",
                message: error.to_string(),
            }
        })?;
        let (next_year, next_month) = if self.month == 12 {
            (
                self.year
                    .checked_add(1)
                    .ok_or_else(|| LedgerError::Validation {
                        field: "month",
                        message: "month exceeds the supported date range".to_string(),
                    })?,
                Month::January,
            )
        } else {
            (
                self.year,
                Month::try_from(self.month + 1).expect("validated next month"),
            )
        };
        let next = Date::from_calendar_date(next_year, next_month, 1).map_err(|error| {
            LedgerError::Validation {
                field: "month",
                message: error.to_string(),
            }
        })?;
        Ok((start, next - Duration::days(1)))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MonthlyCurrencySummary {
    pub currency_id: String,
    pub currency_code: String,
    pub decimal_places: u8,
    pub income_minor: i64,
    pub expense_minor: i64,
    /// Signed balance movement across every entry type. Transfer pairs cancel.
    pub net_change_minor: i64,
    pub entry_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MonthlySummary {
    pub period_start: Date,
    pub period_end: Date,
    /// Totals are partitioned by currency; unlike minor units are never added.
    pub currencies: Vec<MonthlyCurrencySummary>,
}

#[allow(private_bounds)]
impl<R: LedgerReadRepository> LedgerService<R> {
    pub fn monthly_summary(&self, month: YearMonth) -> LedgerResult<MonthlySummary> {
        let (period_start, period_end) = month.bounds()?;
        let currencies = self
            .repository
            .summarize_entries(period_start, period_end)?
            .into_iter()
            .map(monthly_currency_summary)
            .collect();
        Ok(MonthlySummary {
            period_start,
            period_end,
            currencies,
        })
    }
}

fn monthly_currency_summary(record: MonthlySummaryRecord) -> MonthlyCurrencySummary {
    MonthlyCurrencySummary {
        currency_id: record.currency_id,
        currency_code: record.currency_code,
        decimal_places: record.decimal_places,
        income_minor: record.income_minor,
        expense_minor: record.expense_minor,
        net_change_minor: record.net_change_minor,
        entry_count: record.entry_count,
    }
}
