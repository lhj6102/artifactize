//! Streaming, attempt evidence, budgets, and the review turn's retry lifecycle.
#[cfg(test)]
mod tests;

use super::*;

impl Client {
    /// One turn, sent again while an attempt fails with a rate limit or a transient error
    /// before producing any output or usage, or with a failure of the provider's output
    /// ([`Failure::output_failed`]): at any turn, since every request replays the whole
    /// conversation up to its last tool results. A retry waits as long as the provider's
    /// `Retry-After` asks, or a short backoff, within the caller's deadline. Every attempt
    /// keeps its counters, and its tokens count against the caller's token budget: an output
    /// failure is not sent again once they reach it. A delivered response that fails
    /// [`validate_response`] for another reason fails its attempt and is not retried.
    pub async fn turn(
        &self,
        request: &CompletionRequest,
        context: Turn<'_>,
        attempts: &mut Vec<Attempt>,
    ) -> Result<CompletionResponse, Failure> {
        self.turn_observed(request, context, attempts, &mut |_| {})
            .await
    }

    /// Optional display delivery leaves the provider/retry/budget contract unchanged.
    pub async fn turn_observed(
        &self,
        request: &CompletionRequest,
        context: Turn<'_>,
        attempts: &mut Vec<Attempt>,
        observe: &mut impl FnMut(delivery::Delivery),
    ) -> Result<CompletionResponse, Failure> {
        for attempt in 1..=ATTEMPTS {
            if context.cancellation.is_cancelled() {
                return Err(Failure::cancelled());
            }
            if Instant::now() >= context.deadline {
                return Err(Failure::timeout());
            }
            let usage = Arc::new(ReportedUsage::default());
            let observed = AdapterContext::new(
                usage.clone(),
                Subject::default(),
                format!("turn-{}", context.number),
            );
            let mut emitted = false;
            let mut compacted = None;
            let mut tail = degenerate::Tail::default();
            let sink = delivery::Sink::with_inventory(self.inventory());
            // Task-local registration encloses opening AND every poll, not just request creation.
            let (result, partial) = sink
                .scope(async {
                    let cancelled = || Classified::from(Failure::cancelled());
                    let timeout = || Classified::from(Failure::timeout());
                    let deadline = context.deadline;
                    let opened = tokio::select! {
                        biased;
                        _ = context.cancellation.cancelled() => return (Err(cancelled()), None),
                        _ = tokio::time::sleep_until(deadline) => return (Err(timeout()), None),
                        opened = self.stream(request.clone(), observed, context.compaction.as_ref()) => opened,
                    };
                    let mut stream = match opened {
                        Ok(stream) => stream,
                        Err(failure) => return (Err(failure), None),
                    };
                    let mut cadence = tokio::time::interval(delivery::CADENCE);
                    cadence.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                    let read = loop {
                        tokio::select! {
                            biased;
                            _ = context.cancellation.cancelled() => break Err(cancelled()),
                            _ = tokio::time::sleep_until(deadline) => break Err(timeout()),
                            _ = cadence.tick() => {
                                sink.deliver_using(context.number, attempt, || self.inventory(), observe);
                            }
                            item = stream.next() => match item {
                                Some(Ok(item)) => {
                                    emitted = true;
                                    if let Item::Unknown(payload) = &item
                                        && payload.value()["type"] == compaction::ITEM_TYPE
                                    {
                                        // The latest compaction stands for all before it.
                                        compacted = Some(payload.value().clone());
                                    }
                                    sink.normalized(&item);
                                    if let Item::Event(StreamEvent::Text { text, .. }) = &item
                                        && let Err(failure) = tail.push(text)
                                    {
                                        break Err(Classified::from(failure));
                                    }
                                    if sink.ready() {
                                        sink.deliver_using(context.number, attempt, || self.inventory(), observe);
                                    }
                                }
                                Some(Err(error)) => break Err(self.classify(&error, time::OffsetDateTime::now_utc(), &self.inventory())),
                                None => break Ok(()),
                            }
                        }
                    };
                    sink.deliver_using(context.number, attempt, || self.inventory(), observe);
                    let partial = stream.partial();
                    let result = match read {
                        Ok(()) => stream.finish().await.map_err(|error| self.classify(&error, time::OffsetDateTime::now_utc(), &self.inventory())),
                        Err(error) => Err(error),
                    };
                    let final_response = result.as_ref().ok().unwrap_or(&partial);
                    if result.is_ok() {
                        sink.final_response(&final_response.choice, &self.inventory());
                    }
                    sink.deliver_using(context.number, attempt, || self.inventory(), observe);
                    if let Err(error) = &result {
                        observe(delivery::Delivery {
                            turn: context.number,
                            attempt,
                            block: delivery::Block::Attempt,
                            kind: delivery::DeliveryKind::Text,
                            text: self.inventory().scrub(&error.message),
                            state: delivery::DeliveryState::Interrupted,
                        });
                    }
                    (result, Some(partial))
                })
                .await;
            let mut counters = usage.0.lock().unwrap().clone();
            if let Some(partial) = &partial {
                add_cache_usage(&mut counters, partial);
            }
            if let Ok(response) = &result {
                add_cache_usage(&mut counters, response);
            }
            let used_tokens = counters.values().any(|value| *value > 0);
            // rig totals include cache reads/writes; absent usage is zero only for enforcement.
            let spent = result
                .as_ref()
                .ok()
                .or(partial.as_ref())
                .and_then(|response| response.usage.total_tokens)
                .unwrap_or(0);
            *context.tokens_used = context.tokens_used.saturating_add(spent);
            let inventory = self.inventory();
            counters.retain(|_, counter| !inventory.contains(&counter.to_string()));
            let result = result
                .and_then(|response| {
                    validate_response(&response, context.model)?;
                    let mut response = protect_response(response, &inventory)?;
                    if sink.output_overlaps(&response.choice, &inventory) {
                        if response.choice.iter().any(|item| {
                            matches!(item, rig_core::message::AssistantContent::ToolCall(_))
                        }) {
                            return Err(protected_tool_call().into());
                        }
                        withhold_non_calls(&mut response.choice);
                    }
                    Ok(response)
                })
                .map_err(|mut error| {
                    error.message = inventory.scrub(&error.message);
                    error
                });
            // A compaction counts once its response is usable, and never when it could carry
            // a credential: it is opaque, so it is dropped rather than scrubbed.
            let compacted = compacted
                .filter(|_| result.is_ok())
                .filter(|item| !inventory.contains(&item.to_string()))
                .and_then(|item| {
                    compaction::Compaction::from_item(&item, request.chat_history.len())
                });
            if compacted.is_some() {
                counters.insert(compaction::COUNTER.into(), 1);
            }
            attempts.push(Attempt {
                turn: context.number,
                attempt,
                usage: counters.into(),
                error: result.as_ref().err().map(|failure| failure.message.clone()),
                error_code: result.as_ref().err().map(|failure| failure.code),
            });
            let failure = match result {
                Ok(response) => {
                    if compacted.is_some() {
                        *context.compaction = compacted;
                    }
                    return Ok(response);
                }
                Err(failure) => failure,
            };
            // A compacted context the backend no longer accepts gives way to the whole
            // history it stands for, which the conversation kept.
            if context
                .compaction
                .as_ref()
                .is_some_and(|compaction| rejected(&failure, compaction))
                && attempt < ATTEMPTS
            {
                *context.compaction = None;
                continue;
            }
            // A stream that broke off after its output began was a sound request.
            let failure = if failure.code == Code::Transient && (emitted || used_tokens) {
                Classified {
                    output_failed: true,
                    ..failure
                }
            } else {
                failure
            };
            // A failed output is already paid for; sending the same request again repeats
            // only this turn, and the next answer rarely fails the same way.
            let retry = if failure.output_failed {
                context
                    .max_tokens
                    .is_none_or(|limit| *context.tokens_used < limit)
            } else {
                failure.code.retryable() && !emitted && !used_tokens
            };
            if !retry || attempt == ATTEMPTS {
                return Err(failure.into());
            }
            let wait = failure
                .retry_after
                .unwrap_or(RETRY_BACKOFF_BASE * (1 << (attempt - 1)));
            // A wait too long to add to now is past any deadline.
            if failure.retry_after.is_some()
                && Instant::now()
                    .checked_add(wait)
                    .is_none_or(|end| end >= context.deadline)
            {
                return Err(self.scrub_failure(Failure::new(
                    failure.code,
                    format!(
                        "{}. The provider asked to retry after {:.1} s, past the request deadline.",
                        failure.message.trim_end_matches('.'),
                        wait.as_secs_f64()
                    ),
                )));
            }
            tokio::select! {
                _ = context.cancellation.cancelled() => return Err(Failure::cancelled()),
                _ = tokio::time::sleep_until(context.deadline) => return Err(Failure::timeout()),
                _ = tokio::time::sleep(wait) => {},
            }
        }
        unreachable!()
    }
}

pub struct Turn<'a> {
    pub number: usize,
    /// The model the request asked for; a response from another model fails its attempt.
    pub model: &'a ModelId,
    pub deadline: Instant,
    pub cancellation: &'a CancellationToken,
    /// The caller's token budget, if any.
    pub max_tokens: Option<u64>,
    /// The tokens already spent; every attempt of the turn adds its own.
    pub tokens_used: &'a mut u64,
    /// The conversation's compacted context: sent in place of what it stands for, and
    /// replaced when the backend compacts the context again.
    pub compaction: &'a mut Option<compaction::Compaction>,
}

/// The backend refused the compacted context it was sent, which it names.
fn rejected(failure: &Classified, compaction: &compaction::Compaction) -> bool {
    failure.code == Code::ProviderError
        && failure.message.contains("invalid_encrypted_content")
        && compaction
            .id()
            .is_none_or(|id| failure.message.contains(id))
}

fn add_cache_usage(
    counters: &mut std::collections::BTreeMap<String, u64>,
    response: &CompletionResponse,
) {
    insert_counter(
        counters,
        "cacheWriteTokens",
        response.usage.cache_creation_input_tokens,
    );
    insert_counter(
        counters,
        "cacheWrite1hTokens",
        response
            .raw
            .pointer("/usage/cache_creation/ephemeral_1h_input_tokens")
            .and_then(Value::as_u64),
    );
}

/// A delivered response is usable only from the requested model and when it finished. One
/// stopped at the output cap (`Length`) is a failure of the provider's output.
fn validate_response(response: &CompletionResponse, model: &ModelId) -> Result<(), Failure> {
    if response
        .model
        .as_deref()
        .is_some_and(|actual| actual != model.as_str())
    {
        return Err(Failure::new(
            Code::ProviderError,
            format!(
                "Provider model mismatch: requested {:?}, received {:?}.",
                model.as_str(),
                response.model
            ),
        ));
    }
    let finish = response.finish_reason();
    if !matches!(finish, Some(FinishReason::Stop | FinishReason::ToolCalls)) {
        let failure = Failure::new(
            Code::ProviderError,
            format!("Provider response was incomplete: {finish:?}."),
        );
        return Err(if matches!(finish, Some(FinishReason::Length)) {
            failure.of_output()
        } else {
            failure
        });
    }
    Ok(())
}

fn protect_response(
    mut response: CompletionResponse,
    inventory: &Inventory,
) -> Result<CompletionResponse, Failure> {
    use super::protection::{Protection, protection};
    use rig_core::message::AssistantContent;
    let policy = protection(&response.choice, inventory);
    if policy == Protection::RejectCall {
        return Err(protected_tool_call());
    }
    let crossed = policy == Protection::WithholdDisplay;
    inventory.scrub_joined(
        &mut response
            .choice
            .iter_mut()
            .filter_map(|item| match item {
                AssistantContent::Text(text) => Some(&mut text.text),
                _ => None,
            })
            .collect::<Vec<_>>(),
    );
    for item in &mut response.choice {
        match item {
            AssistantContent::ToolCall(call) => {
                let mut wire = serde_json::to_value(&*call).map_err(|_| protected_tool_call())?;
                if inventory.scrub_json(&mut wire) {
                    return Err(protected_tool_call());
                }
            }
            AssistantContent::Text(text) => {
                if crossed {
                    text.text.clear();
                    text.additional_params = None;
                } else if let Some(parameters) = text.additional_params.take() {
                    let mut value = parameters.into_value();
                    inventory.scrub_json(&mut value);
                    let Value::Object(fields) = value else {
                        unreachable!("additional parameters remain an object");
                    };
                    text.additional_params = rig_core::message::AdditionalParams::new(fields);
                }
            }
            other => {
                let protected_reasoning = policy == Protection::WithholdReasoning
                    && matches!(other, AssistantContent::Reasoning(_));
                // Altering opaque replay/signature data would make the replay invalid.
                let mut wire = serde_json::to_value(&*other).map_err(|_| protected_tool_call())?;
                if crossed || protected_reasoning || inventory.scrub_json(&mut wire) {
                    *other = AssistantContent::text("");
                }
            }
        }
    }
    // Dropping opaque content or scrubbing an escape can bring its neighbors together.
    // Do not let a newly adjacent spelling escape the final output/replay boundary.
    match protection(&response.choice, inventory) {
        Protection::RejectCall => return Err(protected_tool_call()),
        Protection::ScrubSeparately => {}
        Protection::WithholdDisplay | Protection::WithholdReasoning => {
            withhold_non_calls(&mut response.choice);
        }
    }
    for id in [
        &mut response.message_id,
        &mut response.response_id,
        &mut response.provider_request_id,
        &mut response.model,
    ] {
        if id.as_ref().is_some_and(|id| inventory.contains(id)) {
            *id = None;
        }
    }
    response.provider = inventory.scrub(&response.provider);
    // Raw provider envelopes can repeat assistant text in a different item layout. The
    // normalized, joined-scrubbed choice is the only safe output when managing secrets.
    if !inventory.is_empty() {
        response.raw = Value::Null;
    }
    inventory
        .scrub_typed(&mut response.usage)
        .map_err(|_| protected_tool_call())?;
    Ok(response)
}

fn withhold_non_calls(choice: &mut [rig_core::message::AssistantContent]) {
    use rig_core::message::AssistantContent;
    for item in choice {
        if !matches!(item, AssistantContent::ToolCall(_)) {
            *item = AssistantContent::text("");
        }
    }
}

fn protected_tool_call() -> Failure {
    Failure::new(
        Code::ProviderError,
        "Provider response contained a protected credential in a tool call.",
    )
}
