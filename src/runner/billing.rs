use super::*;
use std::io::{BufRead, BufReader};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Invoice {
    from: u64,
    until: u64,
    accounts: Vec<Charge>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Charge {
    account: String,
    provider: String,
    actual_cents: u64,
}
#[derive(Deserialize)]
struct Event {
    at: u64,
    event: String,
    host: String,
    price_cents: Option<u64>,
    provider: Option<String>,
    account: Option<String>,
}
#[derive(Default, Serialize)]
struct Total {
    reservations: u64,
    priced_cents: u64,
    unpriced: u64,
    legacy: u64,
    missing_logs: u64,
}
impl Total {
    fn scan(&mut self, reader: impl BufRead, h: &Host, invoice: &Invoice) -> Result<()> {
        for line in reader.lines() {
            let e: Event = serde_json::from_str(&line?)?;
            if e.event != "reserved" || !(invoice.from..invoice.until).contains(&e.at) {
                continue;
            }
            ensure!(
                e.host == h.name
                    && e.account.as_ref().is_none_or(|a| a == &h.account)
                    && e.provider.as_ref().is_none_or(|p| p == &h.provider),
                "journal identity mismatch for {}",
                h.name
            );
            if e.provider.is_none() || e.account.is_none() {
                self.legacy += 1;
            }
            self.reservations += 1;
            if let Some(price) = e.price_cents {
                self.priced_cents = self
                    .priced_cents
                    .checked_add(price)
                    .context("amount overflow")?;
            } else {
                self.unpriced += 1;
            }
        }
        Ok(())
    }
}
pub fn reconcile(path: &Path, input: &Path, strict: bool) -> Result<()> {
    let cfg: Config = serde_json::from_slice(&fs::read(path)?)?;
    let hosts = cfg.hosts()?;
    let invoice: Invoice = serde_json::from_slice(&fs::read(input)?)?;
    ensure!(
        invoice.from < invoice.until && !invoice.accounts.is_empty(),
        "expected a nonempty invoice and valid interval"
    );
    let mut bills = BTreeMap::new();
    for line in &invoice.accounts {
        ensure!(
            cfg.accounts
                .iter()
                .any(|a| a.name == line.account && a.provider == line.provider),
            "unknown account/provider"
        );
        ensure!(
            bills
                .insert(line.account.clone(), line.actual_cents)
                .is_none(),
            "duplicate charge"
        );
    }
    let mut totals: BTreeMap<String, Total> = BTreeMap::new();
    for h in hosts {
        let t = totals.entry(h.account.clone()).or_default();
        let log = path.with_extension(format!("{}.runner-state.jsonl", h.name));
        if log.try_exists()? {
            t.scan(BufReader::new(fs::File::open(&log)?), &h, &invoice)
                .with_context(|| format!("reading {}", log.display()))?;
        } else {
            t.missing_logs += 1;
        }
    }
    let mut clean = true;
    for (account, t) in totals {
        let actual = bills.get(&account).copied();
        let delta = actual
            .filter(|_| t.unpriced == 0 && t.missing_logs == 0)
            .map(|n| i128::from(n) - i128::from(t.priced_cents));
        let matched = delta == Some(0) && t.legacy == 0;
        clean &= matched;
        let provider = &cfg
            .accounts
            .iter()
            .find(|a| a.name == account)
            .unwrap()
            .provider;
        println!(
            "{}",
            json!({"account":account,"provider":provider,"from":invoice.from,"until":invoice.until,"actual_cents":actual,"delta_cents":delta,"matched":matched,"journal":t})
        );
    }
    ensure!(!strict || clean, "unmatched charges or incomplete journals");
    Ok(())
}
