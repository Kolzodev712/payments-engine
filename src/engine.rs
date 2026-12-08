use std::collections::HashMap;

use rust_decimal::Decimal;

use crate::error::ProcessingError;

/// Absolute cap for a consumed amount and for available, held, and total funds.
/// 10^24 fits in `Decimal`'s 96-bit mantissa at scale 0.
pub(crate) fn monetary_limit() -> Decimal {
    Decimal::try_from_i128_with_scale(1_000_000_000_000_000_000_000_000, 0)
        .expect("10^24 fits in Decimal")
}

const MAX_SCALE: u32 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Applied,
    Ignored,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Operation {
    Deposit(Decimal),
    Withdrawal(Decimal),
    Dispute,
    Resolve,
    Chargeback,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Transaction {
    pub client: u16,
    pub tx: u32,
    pub op: Operation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DepositState {
    Normal,
    Disputed,
    ChargedBack,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Deposit {
    client: u16,
    amount: Decimal,
    state: DepositState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Account {
    available: Decimal,
    held: Decimal,
    locked: bool,
}

impl Account {
    fn new() -> Self {
        Self {
            available: Decimal::ZERO,
            held: Decimal::ZERO,
            locked: false,
        }
    }

    pub(crate) fn available(&self) -> Decimal {
        self.available
    }

    pub(crate) fn held(&self) -> Decimal {
        self.held
    }

    pub(crate) fn locked(&self) -> bool {
        self.locked
    }

    pub(crate) fn total(&self) -> Option<Decimal> {
        self.available.checked_add(self.held)
    }
}

#[derive(Debug)]
pub(crate) struct Engine {
    accounts: HashMap<u16, Account>,
    deposits: HashMap<u32, Deposit>,
}

impl Engine {
    pub(crate) fn new() -> Self {
        Self {
            accounts: HashMap::new(),
            deposits: HashMap::new(),
        }
    }

    pub(crate) fn accounts(&self) -> impl Iterator<Item = (u16, &Account)> {
        self.accounts
            .iter()
            .map(|(&client, account)| (client, account))
    }

    pub(crate) fn apply(&mut self, transaction: Transaction) -> Result<Outcome, ProcessingError> {
        match transaction.op {
            Operation::Deposit(amount) => self.deposit(transaction.client, transaction.tx, amount),
            Operation::Withdrawal(amount) => {
                self.withdrawal(transaction.client, transaction.tx, amount)
            }
            Operation::Dispute => {
                self.reference(transaction.client, transaction.tx, DisputeAction::Dispute)
            }
            Operation::Resolve => {
                self.reference(transaction.client, transaction.tx, DisputeAction::Resolve)
            }
            Operation::Chargeback => self.reference(
                transaction.client,
                transaction.tx,
                DisputeAction::Chargeback,
            ),
        }
    }

    fn deposit(
        &mut self,
        client: u16,
        tx: u32,
        amount: Decimal,
    ) -> Result<Outcome, ProcessingError> {
        self.check_amount(tx, amount)?;
        if amount <= Decimal::ZERO {
            self.ensure_account(client);
            return Ok(Outcome::Ignored);
        }
        if self.is_locked(client) {
            return Ok(Outcome::Ignored);
        }
        if self.deposits.contains_key(&tx) {
            return Err(ProcessingError::DuplicateDeposit { tx });
        }

        let current = self
            .accounts
            .get(&client)
            .copied()
            .unwrap_or_else(Account::new);
        let available = current
            .available
            .checked_add(amount)
            .ok_or(ProcessingError::Arithmetic { client, tx })?;
        self.check_balances(client, tx, available, current.held)?;
        self.accounts.insert(
            client,
            Account {
                available,
                held: current.held,
                locked: current.locked,
            },
        );
        self.deposits.insert(
            tx,
            Deposit {
                client,
                amount,
                state: DepositState::Normal,
            },
        );
        Ok(Outcome::Applied)
    }

    fn withdrawal(
        &mut self,
        client: u16,
        tx: u32,
        amount: Decimal,
    ) -> Result<Outcome, ProcessingError> {
        self.check_amount(tx, amount)?;
        if amount <= Decimal::ZERO {
            self.ensure_account(client);
            return Ok(Outcome::Ignored);
        }
        if self.is_locked(client) {
            return Ok(Outcome::Ignored);
        }

        let current = self
            .accounts
            .get(&client)
            .copied()
            .unwrap_or_else(Account::new);
        if current.available < amount {
            self.ensure_account(client);
            return Ok(Outcome::Ignored);
        }
        let available = current
            .available
            .checked_sub(amount)
            .ok_or(ProcessingError::Arithmetic { client, tx })?;
        self.check_balances(client, tx, available, current.held)?;
        self.accounts.insert(
            client,
            Account {
                available,
                held: current.held,
                locked: current.locked,
            },
        );
        Ok(Outcome::Applied)
    }

    fn reference(
        &mut self,
        client: u16,
        tx: u32,
        action: DisputeAction,
    ) -> Result<Outcome, ProcessingError> {
        let Some(deposit) = self.deposits.get(&tx).copied() else {
            self.ensure_account(client);
            return Ok(Outcome::Ignored);
        };
        if deposit.client != client || deposit.state != action.required_state() {
            self.ensure_account(client);
            return Ok(Outcome::Ignored);
        }
        if self.is_locked(client) {
            return Ok(Outcome::Ignored);
        }
        let Some(current) = self.accounts.get(&client).copied() else {
            return Err(ProcessingError::BrokenInvariant { client, tx });
        };

        let amount = deposit.amount;
        let (available, held, locked, state) = match action {
            DisputeAction::Dispute => {
                let available = current
                    .available
                    .checked_sub(amount)
                    .ok_or(ProcessingError::Arithmetic { client, tx })?;
                let held = current
                    .held
                    .checked_add(amount)
                    .ok_or(ProcessingError::Arithmetic { client, tx })?;
                (available, held, current.locked, DepositState::Disputed)
            }
            DisputeAction::Resolve => {
                let available = current
                    .available
                    .checked_add(amount)
                    .ok_or(ProcessingError::Arithmetic { client, tx })?;
                let held = current
                    .held
                    .checked_sub(amount)
                    .ok_or(ProcessingError::Arithmetic { client, tx })?;
                (available, held, current.locked, DepositState::Normal)
            }
            DisputeAction::Chargeback => {
                let held = current
                    .held
                    .checked_sub(amount)
                    .ok_or(ProcessingError::Arithmetic { client, tx })?;
                (current.available, held, true, DepositState::ChargedBack)
            }
        };
        self.check_balances(client, tx, available, held)?;
        self.accounts.insert(
            client,
            Account {
                available,
                held,
                locked,
            },
        );
        self.deposits.insert(
            tx,
            Deposit {
                client,
                amount,
                state,
            },
        );
        Ok(Outcome::Applied)
    }

    fn check_amount(&self, tx: u32, amount: Decimal) -> Result<(), ProcessingError> {
        if amount.scale() > MAX_SCALE || exceeds_limit(amount) {
            return Err(ProcessingError::InvalidAmount { tx });
        }
        Ok(())
    }

    fn check_balances(
        &self,
        client: u16,
        tx: u32,
        available: Decimal,
        held: Decimal,
    ) -> Result<(), ProcessingError> {
        if held < Decimal::ZERO {
            return Err(ProcessingError::BrokenInvariant { client, tx });
        }
        let total = available
            .checked_add(held)
            .ok_or(ProcessingError::Arithmetic { client, tx })?;
        if exceeds_limit(available) || exceeds_limit(held) || exceeds_limit(total) {
            return Err(ProcessingError::BalanceLimit { client, tx });
        }
        Ok(())
    }

    fn ensure_account(&mut self, client: u16) {
        self.accounts.entry(client).or_insert_with(Account::new);
    }

    fn is_locked(&self, client: u16) -> bool {
        self.accounts
            .get(&client)
            .is_some_and(|account| account.locked)
    }
}

#[derive(Clone, Copy)]
enum DisputeAction {
    Dispute,
    Resolve,
    Chargeback,
}

impl DisputeAction {
    fn required_state(self) -> DepositState {
        match self {
            DisputeAction::Dispute => DepositState::Normal,
            DisputeAction::Resolve | DisputeAction::Chargeback => DepositState::Disputed,
        }
    }
}

fn exceeds_limit(amount: Decimal) -> bool {
    amount > monetary_limit() || amount < -monetary_limit()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn money(raw: &str) -> Decimal {
        Decimal::from_str_exact(raw).unwrap()
    }

    fn apply(
        engine: &mut Engine,
        client: u16,
        tx: u32,
        op: Operation,
    ) -> Result<Outcome, ProcessingError> {
        engine.apply(Transaction { client, tx, op })
    }

    fn deposit(
        engine: &mut Engine,
        client: u16,
        tx: u32,
        amount: &str,
    ) -> Result<Outcome, ProcessingError> {
        apply(engine, client, tx, Operation::Deposit(money(amount)))
    }

    fn withdraw(
        engine: &mut Engine,
        client: u16,
        tx: u32,
        amount: &str,
    ) -> Result<Outcome, ProcessingError> {
        apply(engine, client, tx, Operation::Withdrawal(money(amount)))
    }

    fn active_held(engine: &Engine, client: u16) -> Decimal {
        engine
            .deposits
            .values()
            .filter(|deposit| deposit.client == client && deposit.state == DepositState::Disputed)
            .fold(Decimal::ZERO, |sum, deposit| {
                sum.checked_add(deposit.amount).unwrap()
            })
    }

    fn assert_invariants(engine: &Engine, client: u16) {
        let account = engine.accounts.get(&client).unwrap();
        let total = account.total().unwrap();
        assert_eq!(total, account.available.checked_add(account.held).unwrap());
        assert!(account.held >= Decimal::ZERO);
        assert_eq!(account.held, active_held(engine, client));
    }

    fn assert_account(engine: &Engine, client: u16, available: &str, held: &str, locked: bool) {
        let account = engine
            .accounts
            .get(&client)
            .unwrap_or_else(|| panic!("missing account {client}"));
        assert_eq!(account.available, money(available));
        assert_eq!(account.held, money(held));
        assert_eq!(
            account.total().unwrap(),
            money(available).checked_add(money(held)).unwrap()
        );
        assert_eq!(account.locked, locked);
    }

    #[test]
    fn withdrawal_requires_available_funds() {
        let mut engine = Engine::new();
        assert_eq!(deposit(&mut engine, 1, 1, "2.0").unwrap(), Outcome::Applied);
        assert_eq!(
            withdraw(&mut engine, 1, 2, "2.0").unwrap(),
            Outcome::Applied
        );
        assert_account(&engine, 1, "0.0", "0", false);
        assert_eq!(
            withdraw(&mut engine, 1, 3, "0.0001").unwrap(),
            Outcome::Ignored
        );
        assert_account(&engine, 1, "0.0", "0", false);
        assert!(engine.deposits.contains_key(&1));
        assert!(!engine.deposits.contains_key(&3));
    }

    #[test]
    fn dispute_can_make_available_negative_and_held_funds_stay_put() {
        let mut engine = Engine::new();
        deposit(&mut engine, 1, 1, "10").unwrap();
        withdraw(&mut engine, 1, 2, "4").unwrap();
        assert_eq!(
            apply(&mut engine, 1, 1, Operation::Dispute).unwrap(),
            Outcome::Applied
        );
        assert_account(&engine, 1, "-4", "10", false);
        assert_eq!(withdraw(&mut engine, 1, 3, "1").unwrap(), Outcome::Ignored);
        assert_account(&engine, 1, "-4", "10", false);
    }

    #[test]
    fn duplicate_eligible_deposit_writes_nothing() {
        let mut engine = Engine::new();
        deposit(&mut engine, 1, 5, "3").unwrap();
        let error = deposit(&mut engine, 2, 5, "4").unwrap_err();
        assert_eq!(error, ProcessingError::DuplicateDeposit { tx: 5 });
        assert!(!engine.accounts.contains_key(&2));
        assert_account(&engine, 1, "3", "0", false);
        assert_eq!(engine.deposits[&5].amount, money("3"));
        assert_eq!(engine.deposits[&5].client, 1);
    }

    #[test]
    fn non_positive_and_locked_deposits_are_ignored() {
        let mut engine = Engine::new();
        deposit(&mut engine, 1, 1, "5").unwrap();
        assert_eq!(deposit(&mut engine, 2, 1, "0").unwrap(), Outcome::Ignored);
        assert_account(&engine, 2, "0", "0", false);
        assert_eq!(engine.deposits[&1].amount, money("5"));

        apply(&mut engine, 1, 1, Operation::Dispute).unwrap();
        apply(&mut engine, 1, 1, Operation::Chargeback).unwrap();
        assert_eq!(deposit(&mut engine, 1, 1, "9").unwrap(), Outcome::Ignored);
        assert_account(&engine, 1, "0", "0", true);
        assert_eq!(engine.deposits[&1].state, DepositState::ChargedBack);
    }

    #[test]
    fn chargeback_locks_and_can_make_total_negative() {
        let mut engine = Engine::new();
        deposit(&mut engine, 1, 1, "10").unwrap();
        withdraw(&mut engine, 1, 2, "4").unwrap();
        apply(&mut engine, 1, 1, Operation::Dispute).unwrap();
        assert_eq!(
            apply(&mut engine, 1, 1, Operation::Chargeback).unwrap(),
            Outcome::Applied
        );
        assert_account(&engine, 1, "-4", "0", true);
        assert_eq!(deposit(&mut engine, 1, 3, "1").unwrap(), Outcome::Ignored);
        assert_eq!(deposit(&mut engine, 2, 4, "1.5").unwrap(), Outcome::Applied);
        assert_account(&engine, 2, "1.5", "0", false);
    }

    #[test]
    fn dispute_resolve_and_chargeback_follow_deposit_state() {
        let mut engine = Engine::new();
        deposit(&mut engine, 1, 1, "5").unwrap();
        apply(&mut engine, 1, 1, Operation::Dispute).unwrap();
        assert_eq!(
            apply(&mut engine, 1, 1, Operation::Dispute).unwrap(),
            Outcome::Ignored
        );
        assert_account(&engine, 1, "0", "5", false);

        apply(&mut engine, 1, 1, Operation::Resolve).unwrap();
        assert_account(&engine, 1, "5", "0", false);
        assert_eq!(
            apply(&mut engine, 1, 1, Operation::Chargeback).unwrap(),
            Outcome::Ignored
        );
        assert_account(&engine, 1, "5", "0", false);

        apply(&mut engine, 1, 1, Operation::Dispute).unwrap();
        assert_account(&engine, 1, "0", "5", false);
        assert_eq!(engine.deposits[&1].state, DepositState::Disputed);
    }

    #[test]
    fn cross_client_reference_does_not_move_funds() {
        let mut engine = Engine::new();
        deposit(&mut engine, 1, 7, "8").unwrap();
        assert_eq!(
            apply(&mut engine, 2, 7, Operation::Dispute).unwrap(),
            Outcome::Ignored
        );
        assert_account(&engine, 1, "8", "0", false);
        assert_account(&engine, 2, "0", "0", false);
        assert_eq!(engine.deposits[&7].state, DepositState::Normal);
    }

    #[test]
    fn over_limit_candidate_does_not_commit() {
        let mut engine = Engine::new();
        let limit = monetary_limit().to_string();
        assert_eq!(
            deposit(&mut engine, 1, 1, &limit).unwrap(),
            Outcome::Applied
        );
        let error = deposit(&mut engine, 1, 2, "0.0001").unwrap_err();
        assert_eq!(error, ProcessingError::BalanceLimit { client: 1, tx: 2 });
        assert_account(&engine, 1, &limit, "0", false);
        assert!(!engine.deposits.contains_key(&2));

        let too_precise = Decimal::from_str_exact("1.23456").unwrap();
        let error = apply(&mut engine, 3, 3, Operation::Deposit(too_precise)).unwrap_err();
        assert_eq!(error, ProcessingError::InvalidAmount { tx: 3 });
        assert!(!engine.accounts.contains_key(&3));
    }

    #[test]
    fn withdrawal_is_not_retained_and_the_deposit_stays_disputable() {
        let mut engine = Engine::new();
        deposit(&mut engine, 1, 1, "10").unwrap();
        assert_eq!(withdraw(&mut engine, 1, 2, "3").unwrap(), Outcome::Applied);
        assert_account(&engine, 1, "7", "0", false);
        assert!(!engine.deposits.contains_key(&2));

        assert_eq!(
            apply(&mut engine, 1, 2, Operation::Dispute).unwrap(),
            Outcome::Ignored
        );
        assert_account(&engine, 1, "7", "0", false);

        assert_eq!(
            apply(&mut engine, 1, 1, Operation::Dispute).unwrap(),
            Outcome::Applied
        );
        assert_account(&engine, 1, "-3", "10", false);
        assert_eq!(engine.deposits[&1].state, DepositState::Disputed);
    }

    #[test]
    fn deposit_during_an_open_dispute_keeps_held_funds() {
        let mut engine = Engine::new();
        deposit(&mut engine, 1, 1, "5").unwrap();
        apply(&mut engine, 1, 1, Operation::Dispute).unwrap();
        assert_eq!(deposit(&mut engine, 1, 2, "2").unwrap(), Outcome::Applied);
        assert_account(&engine, 1, "2", "5", false);
    }

    #[test]
    fn two_disputes_chargeback_leaves_the_other_held() {
        let mut engine = Engine::new();
        deposit(&mut engine, 1, 1, "5").unwrap();
        deposit(&mut engine, 1, 2, "3").unwrap();
        apply(&mut engine, 1, 1, Operation::Dispute).unwrap();
        apply(&mut engine, 1, 2, Operation::Dispute).unwrap();
        assert_account(&engine, 1, "0", "8", false);
        apply(&mut engine, 1, 1, Operation::Chargeback).unwrap();
        assert_account(&engine, 1, "0", "3", true);
        assert_eq!(engine.deposits[&2].state, DepositState::Disputed);
    }

    #[test]
    fn decimal_amounts_add_exactly_across_scales() {
        let mut engine = Engine::new();
        deposit(&mut engine, 1, 1, "0.1").unwrap();
        deposit(&mut engine, 1, 2, "0.2").unwrap();
        assert_account(&engine, 1, "0.3", "0", false);

        deposit(&mut engine, 2, 3, "10").unwrap();
        deposit(&mut engine, 2, 4, "0.50").unwrap();
        deposit(&mut engine, 2, 5, "0.0001").unwrap();
        assert_account(&engine, 2, "10.5001", "0", false);

        for tx in 10..20 {
            assert_eq!(
                deposit(&mut engine, 3, tx, "0.0001").unwrap(),
                Outcome::Applied
            );
        }
        assert_account(&engine, 3, "0.0010", "0", false);
        assert_eq!(engine.deposits.len(), 2 + 3 + 10);
    }

    #[test]
    fn negative_transfers_and_unknown_references_create_accounts_without_history() {
        let mut engine = Engine::new();
        assert_eq!(
            deposit(&mut engine, 4, 8, "-1.5").unwrap(),
            Outcome::Ignored
        );
        assert_account(&engine, 4, "0", "0", false);
        assert!(!engine.deposits.contains_key(&8));

        assert_eq!(
            withdraw(&mut engine, 5, 9, "-0.01").unwrap(),
            Outcome::Ignored
        );
        assert_account(&engine, 5, "0", "0", false);
        assert!(!engine.deposits.contains_key(&9));

        assert_eq!(withdraw(&mut engine, 6, 10, "1").unwrap(), Outcome::Ignored);
        assert_account(&engine, 6, "0", "0", false);
        assert!(!engine.deposits.contains_key(&10));

        for (client, tx, operation) in [
            (7, 11, Operation::Dispute),
            (8, 12, Operation::Resolve),
            (9, 13, Operation::Chargeback),
        ] {
            assert!(!engine.accounts.contains_key(&client));
            assert_eq!(
                apply(&mut engine, client, tx, operation).unwrap(),
                Outcome::Ignored
            );
            assert_account(&engine, client, "0", "0", false);
            assert!(!engine.deposits.contains_key(&tx));
        }
        assert!(engine.deposits.is_empty());
    }

    #[test]
    fn resolve_and_chargeback_before_a_dispute_are_ignored() {
        let mut engine = Engine::new();
        deposit(&mut engine, 1, 1, "5").unwrap();
        assert_eq!(
            apply(&mut engine, 1, 1, Operation::Resolve).unwrap(),
            Outcome::Ignored
        );
        assert_eq!(
            apply(&mut engine, 1, 1, Operation::Chargeback).unwrap(),
            Outcome::Ignored
        );
        assert_account(&engine, 1, "5", "0", false);
        assert!(!engine.accounts[&1].locked);
        assert_eq!(engine.deposits[&1].state, DepositState::Normal);
    }

    #[test]
    fn cross_client_resolve_and_chargeback_are_ignored() {
        let mut engine = Engine::new();
        deposit(&mut engine, 1, 7, "8").unwrap();
        apply(&mut engine, 1, 7, Operation::Dispute).unwrap();
        assert_eq!(
            apply(&mut engine, 2, 7, Operation::Resolve).unwrap(),
            Outcome::Ignored
        );
        assert_eq!(
            apply(&mut engine, 2, 7, Operation::Chargeback).unwrap(),
            Outcome::Ignored
        );
        assert_account(&engine, 1, "0", "8", false);
        assert_account(&engine, 2, "0", "0", false);
        assert_eq!(engine.deposits[&7].state, DepositState::Disputed);
        assert!(!engine.accounts[&1].locked);
    }

    #[test]
    fn locked_account_ignores_every_operation_and_keeps_other_holds() {
        let mut engine = Engine::new();
        deposit(&mut engine, 1, 1, "10").unwrap();
        deposit(&mut engine, 1, 2, "4").unwrap();
        deposit(&mut engine, 1, 3, "1").unwrap();
        apply(&mut engine, 1, 1, Operation::Dispute).unwrap();
        apply(&mut engine, 1, 2, Operation::Dispute).unwrap();
        assert_eq!(
            apply(&mut engine, 1, 1, Operation::Chargeback).unwrap(),
            Outcome::Applied
        );
        assert_account(&engine, 1, "1", "4", true);
        assert_invariants(&engine, 1);

        assert_eq!(deposit(&mut engine, 1, 4, "200").unwrap(), Outcome::Ignored);
        assert_eq!(withdraw(&mut engine, 1, 5, "1").unwrap(), Outcome::Ignored);
        assert_eq!(
            apply(&mut engine, 1, 3, Operation::Dispute).unwrap(),
            Outcome::Ignored
        );
        assert_eq!(
            apply(&mut engine, 1, 2, Operation::Resolve).unwrap(),
            Outcome::Ignored
        );
        assert_eq!(
            apply(&mut engine, 1, 2, Operation::Chargeback).unwrap(),
            Outcome::Ignored
        );
        assert_eq!(
            apply(&mut engine, 1, 1, Operation::Dispute).unwrap(),
            Outcome::Ignored
        );

        assert_account(&engine, 1, "1", "4", true);
        assert_eq!(engine.deposits[&1].state, DepositState::ChargedBack);
        assert_eq!(engine.deposits[&2].state, DepositState::Disputed);
        assert_eq!(engine.deposits[&3].state, DepositState::Normal);
        assert!(!engine.deposits.contains_key(&4));
        assert!(!engine.deposits.contains_key(&5));
        assert_invariants(&engine, 1);

        assert_eq!(deposit(&mut engine, 2, 6, "2.5").unwrap(), Outcome::Applied);
        assert_account(&engine, 2, "2.5", "0", false);
        assert!(!engine.accounts[&2].locked);
    }

    #[test]
    fn derived_total_above_the_limit_does_not_commit() {
        let mut engine = Engine::new();
        let limit = monetary_limit().to_string();
        deposit(&mut engine, 1, 1, &limit).unwrap();
        apply(&mut engine, 1, 1, Operation::Dispute).unwrap();
        assert_account(&engine, 1, "0", &limit, false);

        let error = deposit(&mut engine, 1, 2, "0.0001").unwrap_err();
        assert_eq!(error, ProcessingError::BalanceLimit { client: 1, tx: 2 });
        assert_account(&engine, 1, "0", &limit, false);
        assert_eq!(engine.deposits[&1].state, DepositState::Disputed);
        assert!(!engine.deposits.contains_key(&2));
        assert_invariants(&engine, 1);
    }

    #[test]
    fn amount_above_the_limit_is_rejected_before_any_account_exists() {
        let mut engine = Engine::new();
        let over = monetary_limit().checked_add(money("1")).unwrap();
        let error = apply(&mut engine, 1, 1, Operation::Deposit(over)).unwrap_err();
        assert_eq!(error, ProcessingError::InvalidAmount { tx: 1 });
        assert!(engine.accounts.is_empty());
        assert!(engine.deposits.is_empty());
    }

    #[test]
    fn second_maximum_dispute_keeps_both_deposits_unchanged() {
        let mut engine = Engine::new();
        let limit = monetary_limit().to_string();
        deposit(&mut engine, 1, 1, &limit).unwrap();
        withdraw(&mut engine, 1, 3, &limit).unwrap();
        deposit(&mut engine, 1, 2, &limit).unwrap();
        withdraw(&mut engine, 1, 4, &limit).unwrap();
        assert_account(&engine, 1, "0", "0", false);

        assert_eq!(
            apply(&mut engine, 1, 1, Operation::Dispute).unwrap(),
            Outcome::Applied
        );
        assert_account(&engine, 1, &format!("-{limit}"), &limit, false);
        assert_eq!(engine.deposits[&1].state, DepositState::Disputed);
        assert_eq!(engine.deposits[&2].state, DepositState::Normal);

        let error = apply(&mut engine, 1, 2, Operation::Dispute).unwrap_err();
        assert_eq!(error, ProcessingError::BalanceLimit { client: 1, tx: 2 });
        assert_account(&engine, 1, &format!("-{limit}"), &limit, false);
        assert_eq!(engine.deposits[&1].state, DepositState::Disputed);
        assert_eq!(engine.deposits[&2].state, DepositState::Normal);
        assert_eq!(engine.deposits[&1].amount, monetary_limit());
        assert_eq!(engine.deposits[&2].amount, monetary_limit());
        assert!(!engine.accounts[&1].locked);
        assert_invariants(&engine, 1);
    }

    #[test]
    fn representative_sequence_matches_the_calculated_balances() {
        let mut engine = Engine::new();

        deposit(&mut engine, 1, 1, "100").unwrap();
        assert_account(&engine, 1, "100", "0", false);
        assert_invariants(&engine, 1);

        deposit(&mut engine, 1, 2, "50").unwrap();
        assert_account(&engine, 1, "150", "0", false);
        assert_invariants(&engine, 1);

        withdraw(&mut engine, 1, 3, "120").unwrap();
        assert_account(&engine, 1, "30", "0", false);
        assert!(!engine.deposits.contains_key(&3));
        assert_invariants(&engine, 1);

        apply(&mut engine, 1, 1, Operation::Dispute).unwrap();
        assert_account(&engine, 1, "-70", "100", false);
        assert_invariants(&engine, 1);

        apply(&mut engine, 1, 2, Operation::Dispute).unwrap();
        assert_account(&engine, 1, "-120", "150", false);
        assert_invariants(&engine, 1);

        apply(&mut engine, 1, 1, Operation::Resolve).unwrap();
        assert_account(&engine, 1, "-20", "50", false);
        assert_eq!(engine.deposits[&1].state, DepositState::Normal);
        assert_invariants(&engine, 1);

        apply(&mut engine, 1, 2, Operation::Chargeback).unwrap();
        assert_account(&engine, 1, "-20", "0", true);
        assert_eq!(engine.deposits[&2].state, DepositState::ChargedBack);
        assert_invariants(&engine, 1);

        let before = engine.accounts[&1];
        assert_eq!(deposit(&mut engine, 1, 4, "200").unwrap(), Outcome::Ignored);
        assert_eq!(engine.accounts[&1], before);
        assert!(!engine.deposits.contains_key(&4));
        assert!(engine.accounts[&1].locked);
        assert_eq!(engine.deposits[&1].state, DepositState::Normal);
        assert_eq!(engine.deposits[&2].state, DepositState::ChargedBack);
    }
}
