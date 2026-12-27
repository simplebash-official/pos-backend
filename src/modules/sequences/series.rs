/// A document-number series: the counter it runs on and how its numbers are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Series {
    /// The stored counter's name. Renaming one restarts its numbers.
    pub counter: &'static str,
    pub prefix: &'static str,
    pub padding: usize,
}

/// The series `name` stands for, whichever way it is spelled (`invoices`, `credit_note`,
/// `cashMovement`), so every spelling takes its numbers from one counter.
#[must_use]
pub(crate) fn series(name: &str) -> Option<Series> {
    let (counter, prefix, padding) = match name.to_lowercase().replace('_', "").as_str() {
        "invoice" | "invoices" => ("invoice", "INV-", 6),
        "creditnote" | "creditnotes" => ("creditNote", "CN-", 6),
        "repair" | "repairs" => ("repair", "REP-", 6),
        "printjob" | "printjobs" => ("printjob", "PRN-", 6),
        "purchase" | "purchases" => ("purchase", "PUR-", 6),
        "order" | "orders" => ("order", "ORD-", 6),
        "session" | "sessions" | "registersession" | "registersessions" => ("session", "SES-", 6),
        "cashmovement" | "cashmovements" => ("cash_movement", "CSH-", 6),
        "expense" | "expenses" => ("expense", "EXP-", 6),
        "income" | "incomes" => ("income", "INC-", 6),
        "warranty" => ("warranty", "WTY-", 6),
        "warrantyclaim" => ("warranty_claim", "WCL-", 6),
        "advance" | "advances" => ("advance", "ADV-", 6),
        // Four digits: quotations are rarer than invoices. No year in the number: the counter is
        // one running sequence.
        "quotation" | "quotations" => ("quotation", "QUO-", 4),
        _ => return None,
    };
    Some(Series {
        counter,
        prefix,
        padding,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_spelling_of_a_series_shares_one_counter() {
        for (spellings, counter) in [
            (["invoice", "invoices", "Invoice"], "invoice"),
            (["creditNote", "credit_note", "creditnotes"], "creditNote"),
            (
                ["cashMovement", "cash_movement", "cash_movements"],
                "cash_movement",
            ),
            (
                ["warrantyClaim", "warranty_claim", "warrantyclaim"],
                "warranty_claim",
            ),
            (["printJob", "print_job", "printjobs"], "printjob"),
        ] {
            for name in spellings {
                assert_eq!(
                    series(name).map(|found| found.counter),
                    Some(counter),
                    "{name}"
                );
            }
        }
        assert_eq!(series("nothing"), None);
    }
}
