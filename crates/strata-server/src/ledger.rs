use std::collections::BTreeMap;
#[derive(Clone, Copy, Debug, Ord, PartialOrd, Eq, PartialEq)]
pub struct AccountId(pub u32);
#[derive(Clone, Copy, Debug, Ord, PartialOrd, Eq, PartialEq)]
pub struct AssetId(pub u16);
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Posting<A = AccountId, B = AssetId> {
    pub account: A,
    pub asset: B,
    pub delta: i64,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LedgerTransaction<A = AccountId, B = AssetId> {
    pub tx_id: u64,
    pub idempotency_key: String,
    pub reason: String,
    pub postings: Vec<Posting<A, B>>,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LedgerError<A = AccountId, B = AssetId> {
    EmptyKey,
    EmptyPostings,
    ZeroPosting,
    Unbalanced(B, i128),
    Conflict,
    Insufficient(A, B, i64, i128),
    Overflow,
}
#[derive(Clone, Debug)]
pub struct Ledger<A = AccountId, B = AssetId> {
    balances: BTreeMap<(A, B), i64>,
    journal: Vec<LedgerTransaction<A, B>>,
    index: BTreeMap<String, usize>,
}
impl<A: Copy + Ord, B: Copy + Ord> Default for Ledger<A, B> {
    fn default() -> Self {
        Self {
            balances: BTreeMap::new(),
            journal: vec![],
            index: BTreeMap::new(),
        }
    }
}
impl<A: Copy + Ord, B: Copy + Ord> Ledger<A, B> {
    pub fn balances(&self) -> &BTreeMap<(A, B), i64> {
        &self.balances
    }
    pub fn balance(&self, account: A, asset: B) -> i64 {
        self.balances.get(&(account, asset)).copied().unwrap_or(0)
    }
    pub fn journal(&self) -> &[LedgerTransaction<A, B>] {
        &self.journal
    }
    pub fn receipt(&self, key: &str) -> Option<&LedgerTransaction<A, B>> {
        self.index.get(key).map(|i| &self.journal[*i])
    }
    pub fn post(
        &mut self,
        key: &str,
        reason: String,
        postings: Vec<Posting<A, B>>,
        protected: impl Fn(A) -> bool,
    ) -> Result<u64, LedgerError<A, B>> {
        if key.trim().is_empty() {
            return Err(LedgerError::EmptyKey);
        }
        if let Some(tx) = self.receipt(key) {
            return if tx.postings == postings && tx.reason == reason {
                Ok(tx.tx_id)
            } else {
                Err(LedgerError::Conflict)
            };
        }
        if postings.is_empty() {
            return Err(LedgerError::EmptyPostings);
        }
        let mut sums = BTreeMap::new();
        let mut changes = BTreeMap::new();
        for p in &postings {
            if p.delta == 0 {
                return Err(LedgerError::ZeroPosting);
            }
            let sum = sums.entry(p.asset).or_insert(0i128);
            *sum = sum
                .checked_add(i128::from(p.delta))
                .ok_or(LedgerError::Overflow)?;
            let change = changes.entry((p.account, p.asset)).or_insert(0i128);
            *change = change
                .checked_add(i128::from(p.delta))
                .ok_or(LedgerError::Overflow)?;
        }
        for (asset, sum) in sums {
            if sum != 0 {
                return Err(LedgerError::Unbalanced(asset, sum));
            }
        }
        let mut next = Vec::with_capacity(changes.len());
        for ((account, asset), delta) in changes {
            let current = self.balance(account, asset);
            let new = i128::from(current)
                .checked_add(delta)
                .ok_or(LedgerError::Overflow)?;
            if new < 0 && protected(account) {
                let debit = delta.checked_neg().ok_or(LedgerError::Overflow)?;
                return Err(LedgerError::Insufficient(account, asset, current, debit));
            }
            next.push((
                (account, asset),
                i64::try_from(new).map_err(|_| LedgerError::Overflow)?,
            ));
        }
        let idx = self.journal.len();
        let tx_id = u64::try_from(idx)
            .ok()
            .and_then(|v| v.checked_add(1))
            .ok_or(LedgerError::Overflow)?;
        self.balances.extend(next);
        self.index.insert(key.to_owned(), idx);
        self.journal.push(LedgerTransaction {
            tx_id,
            idempotency_key: key.to_owned(),
            reason,
            postings,
        });
        Ok(tx_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_partial_journal_writes_and_key_reuse() {
        let mut ledger = Ledger::default();
        let asset = AssetId(2);
        let source = AccountId(1);
        let client = AccountId(2);
        let tx = |amount: i64| {
            vec![
                Posting {
                    account: source,
                    asset,
                    delta: -amount,
                },
                Posting {
                    account: client,
                    asset,
                    delta: amount,
                },
            ]
        };
        for _ in 0..2 {
            assert_eq!(
                ledger.post("one", "credit".into(), tx(i64::MAX), |a| a == client),
                Ok(1)
            )
        }
        assert!(matches!(
            ledger.post("one", "credit".into(), tx(1), |_| false),
            Err(LedgerError::Conflict)
        ));
        assert!(matches!(
            ledger.post("two", "credit".into(), tx(1), |_| false),
            Err(LedgerError::Overflow)
        ));
        assert_eq!(
            (ledger.balance(client, asset), ledger.journal().len()),
            (i64::MAX, 1)
        );
    }
}
