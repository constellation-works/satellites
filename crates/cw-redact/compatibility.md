# One-shot compatibility cases

The pinned projects test some of the same inputs with different expected
outputs. The table maps each redaction test at the design pins to the public
API cases in [live.rs](tests/live.rs) and [shape.rs](tests/shape.rs). Test
names below identify the upstream behavior. The local fixtures are synthetic.
A caller row describes the boundary of this crate. Run that project's own
suite again before switching it.

The design keeps Orbit's context rules. A line starting with Authorization
loses the whole header value, including trailing prose. In standalone text the
bearer rule masks the next credential token even when it is an ordinary word,
so `Bearer authentication` changes while `authentication` alone stays. Canon
previously preserved the phrase and masked only the token in a header.
Scribe preserved “a bearer of good news” where this rule masks “of”. A
marker capped at the input length keeps short fields within their limits.
Measure the standalone rule's false positives before adding imported rules.

Names and labels are public metadata. Output uses the caller's marker
function and original byte offsets. The design preserves JSON field names,
including keys that look sensitive. Orbit must keep its own key scrubbing
and collision handling for untrusted keys. Empty textual captures carry
no bytes and stay empty. Credential-named fields in the structured walk
use the whole-value marker. Caller policies also cover shorter argv-only
rules, per-project tokens and which fields can carry sensitive information.

## orbit at `bfd9364f64` in `orbit-common`

`crates/orbit-common/tests/common/mechanisms/security.rs`

| Upstream test | Case or owner |
| --- | --- |
| `env_redaction_preserves_session_metadata_and_small_counters` | Session metadata and small counters |
| `env_redaction_preserves_session_metadata_and_small_counters_child` | Session metadata and small counters |
| `session_metadata_exclusion_keeps_credential_and_unlisted_session_names_sensitive` | Session metadata and small counters |
| `explicit_values_cover_overlapping_original_spans` | Transitive overlaps |
| `explicit_values_keep_adjacent_matches_as_separate_markers` | Adjacent matches |
| `explicit_values_collapse_dense_overlaps_across_variants` | Dense overlap |
| `explicit_values_advance_past_multibyte_characters_when_overlapping` | UTF-8 offsets |
| `explicit_value_masking_exposes_adjacent_credential_boundary` | Exposed boundaries |
| `explicit_value_masking_masks_boundary_exposed_credentials_containing_inner_literals` | Inner literals |
| `explicit_value_masking_ignores_literal_marker_text_in_original_input` | Original marker text |
| `explicit_value_masking_does_not_bridge_inner_literals_with_delimiters` | Delimiter preservation |
| `explicit_value_masking_does_not_count_non_ascii_inner_literals_toward_sk_floor` | Token alphabet and byte boundaries |
| `explicit_values_do_not_duplicate_empty_json_credential_markers` | Empty capture difference above |
| `explicit_values_and_credential_patterns_merge_overlapping_spans_in_either_direction` | Live and shape unions |
| `segment_tracking_pattern_redactor_matches_apply_str_across_all_rule_shapes` | Provider, SSH and context table |
| `redact_all_scrubs_key_query_params_case_insensitively` | Query key case |
| `redact_all_on_serialized_json_keeps_it_parseable` | Serialized JSON and query delimiters |
| `redact_all_masks_same_line_api_key_assignments_and_keeps_key_names` | Assignment names |
| `redact_all_leaves_following_line_alone_after_empty_api_key_assignment` | Empty assignment |
| `redact_all_masks_prefixed_api_key_values_in_pretty_printed_json` | Pretty JSON |
| `redact_all_masks_embedded_quotes_in_api_key_assignments` | Quoted assignments |
| `redact_all_scrubs_provider_scm_cloud_tokens_and_connection_passwords` | Provider shapes and URLs |
| `redact_all_masks_lease_listener_tokens_in_captured_output` | Caller rule for project-specific tokens |
| `genuine_credential_all_letter_secret_still_redacted_alongside_git_author_name` | Caller metadata and live values |
| `genuine_credential_all_letter_secret_still_redacted_alongside_git_author_name_child` | Caller metadata and live values |
| `redact_all_json_with_keys_preserves_literal_suffixes_and_bounds_collision_allocations` | Caller owns key collision handling |
| `escaped_quotes_in_authorization_and_aws_secret_json_values_redact_completely` | Escaped JSON strings |
| `home_dir_redaction_covers_delimited_and_trailing_separator_homes_but_not_siblings` | Caller home-directory policy |
| `home_dir_redaction_covers_delimited_and_trailing_separator_homes_but_not_siblings_child` | Caller home-directory policy |
| `home_dir_redaction_ignores_a_root_home` | Caller home-directory policy |
| `home_dir_redaction_ignores_a_root_home_child` | Caller home-directory policy |
| `a_registered_secret_is_covered_in_its_escaped_forms` | Escaped forms |
| `registered_secrets_expire_on_read_without_a_later_registration` | Caller registry lifetime and count |
| `registered_secrets_are_bounded_and_the_oldest_give_way` | Caller registry lifetime and count |
| `process_secret_registry_child` | Caller registry lifetime and count |

## canon at `5b9291cb19` in `canon-core`

`crates/canon-core/src/app/inbox/tests/redact.rs`

| Upstream test | Case or owner |
| --- | --- |
| `a_live_secret_value_is_masked_wherever_it_stands_as_a_word` | Delimited live values |
| `a_value_inside_a_longer_identifier_is_not_masked` | Glued values now masked per live-value decision |
| `a_short_value_and_an_unlisted_variable_mask_nothing` | Eligibility and caller selection |
| `an_ordinary_word_in_a_secret_variable_is_not_masked` | Ordinary words |
| `a_bearer_token_and_a_provider_key_are_masked` | Bearer and provider shapes |
| `ordinary_words_and_identifiers_are_left_alone` | Bearer difference above and identifier boundaries |
| `a_draft_masks_each_string_at_any_depth` | JSON walk |
| `every_secret_variable_is_one_the_redactor_reads` | Caller variable inventory |
| `the_writers_inventory_names_each_command_that_persists_text` | Caller writer inventory |
| `diagnostic_writers_mask_secrets_and_keep_ordinary_words_in_public_and_durable_text` | Caller persistence and diagnostic policies |
| `filing_stores_no_secret_in_any_field` | Caller persistence and diagnostic policies |
| `drafting_stores_no_secret_in_the_change` | Caller persistence and diagnostic policies |
| `drafting_refuses_the_unredacted_quote_of_a_redacted_correction` | Caller persistence and diagnostic policies |
| `writing_refuses_a_stored_draft_whose_redaction_holds_the_quote` | Caller persistence and diagnostic policies |
| `resolving_stores_no_secret_in_the_reason` | Caller persistence and diagnostic policies |
| `writing_a_legacy_draft_redacts_it_before_amend_persists` | Caller persistence and diagnostic policies |
| `a_short_bearer_token_at_the_field_limits_is_masked_without_growing` | Length-capped markers and header difference above |
| `drafting_an_item_at_the_text_limit_with_a_short_bearer_token_succeeds` | Length-capped markers and header difference above |
| `resolving_an_item_at_the_text_limit_with_a_short_bearer_token_succeeds` | Length-capped markers and header difference above |

## scribe at `7b528fd1e0` in `scribe-store`

`crates/scribe-store/src/tests/redact.rs`

| Upstream test | Case or owner |
| --- | --- |
| `the_redacted_field_inventory_is_exactly_the_fields_masked` | Caller field inventory |
| `identifiers_and_paths_are_not_masked` | Caller field selection |
| `a_bearer_token_in_an_authorization_header_is_masked` | Header difference above |
| `a_ghp_token_is_masked` | GitHub classic |
| `a_github_pat_token_is_masked` | GitHub fine-grained |
| `an_sk_ant_key_is_masked` | Provider prefix with suffix |
| `a_plain_sk_key_is_masked` | Provider prefix |
| `an_akia_access_key_id_is_masked` | AWS identifier |
| `slack_tokens_are_masked` | Slack token |
| `a_pem_private_key_block_is_masked_whole` | PEM including missing end |
| `a_credential_shape_is_masked_in_a_stored_entry_field` | Caller field selection and providers |
| `ordinary_words_and_short_lookalikes_survive_shape_masking` | Short shapes and identifiers |
| `a_masked_segment_heading_stays_within_its_limit` | Caller truncation policy |
| `tag_description_is_redacted_at_the_same_boundary` | Caller field selection |

## scribe at `7b528fd1e0` in `scribe-core`

`crates/scribe-core/src/tests/redact.rs`

| Upstream test | Case or owner |
| --- | --- |
| `a_configured_secret_is_masked_in_every_covered_field` | Caller field selection and live values |
| `short_unset_and_overlapping_values_are_handled` | Eligibility and overlap |
