//! Linear-time (`O(n)`, zero backtracking regexes) Markdown escaping,
//! compile-time safe `MarkdownText` (`FeedMarkdown`), ReDoS/huge-payload guards,
//! safe email Markdown/CID/plain-text rendering, and per-channel message fit
//! budgets (`ou-markdown`).

mod code_fence;
pub mod email;
pub mod escape;
pub mod feed_lead;
pub mod fit;
pub mod guards;
mod named_links;
pub mod plain;
pub mod series_labels;
mod unicode;
mod visitors;

pub use code_fence::CodeFence;
pub use email::{
    decode_character_references, render_email_markdown, to_carried_logo, CarriedLogo,
    EmailCarriedLogos, EmailHtmlWithInlineImages, EmailInlineImage, EmailInlineImageLimits,
    EmailInlineImages, EmailLogo, EmailOwnImage, EmailPlainText, EmailSize, EmailWithCarriedLogos,
    EmailWithinLimit, EMAIL_LOGO_FILE_NAME, EMAIL_TRUNCATED_TEXT_NOTE,
    EMAIL_TRUNCATED_TEXT_NOTE_HTML, MAX_ADDRESSES_READ_PER_EMAIL, MAX_CARRIED_LOGOS_PER_EMAIL,
    MAX_CARRIED_LOGO_BYTES, MAX_EMAIL_BYTES, MAX_EMAIL_FIELD_HTML_BYTES,
    MAX_EMAIL_TEXT_PART_LENGTH, MAX_INLINE_IMAGE_BYTES, MAX_INLINE_IMAGE_COUNT,
    MAX_LOGO_ADDRESS_LENGTH, MAX_MARKED_EMAIL_MARKDOWN_LENGTH,
};
pub use escape::{
    encode_link_address, escape_markdown_inline, escape_markdown_value, markdown_code_span,
    markdown_table_cell, neutralize_ai_written_markdown, neutralize_chat_control_sequences,
    neutralize_chat_link_sequences, neutralize_untrusted_markdown, neutralize_untrusted_value,
    safe_html_escape, FeedMarkdown, FeedMarkdownBuilder, MarkdownArg, MarkdownText,
    NumberedListItem, SafeHtml, ValuePlace, LEXED_TEXT_MAX_LENGTH, WORD_JOINER, WORD_JOINER_STR,
};
pub use feed_lead::lead_with_author;
pub use fit::{
    chunk_slack_section_text, convert_markdown_tables_for_slack, fit_push_texts, fit_telegram_html,
    fit_telegram_message, fit_text_to_length, fit_texts_to_budget, fit_whatsapp_template_variables,
    get_water_level, is_slack_inline_image_supported, is_teams_inline_image_supported,
    split_slack_section_text, utf16_len, MicrosoftTeamsMessageSize, TelegramMessageText,
    FIT_MARGIN, MAX_CALL_AND_SMS_GATEWAY_MESSAGE_LENGTH, MAX_CALL_TWIML_LENGTH,
    MAX_DISCORD_MESSAGE_LENGTH, MAX_FIT_ATTEMPTS, MAX_PUSH_TEXT_BYTES, MAX_SMS_LENGTH,
    MAX_TELEGRAM_MESSAGE_LENGTH, MAX_WHATSAPP_TEMPLATE_TEXT_LENGTH,
    MICROSOFT_TEAMS_CARD_SIZE_BUDGETS_IN_BYTES, MICROSOFT_TEAMS_INCOMING_WEBHOOK_BUDGET_IN_BYTES,
    MICROSOFT_TEAMS_MARKDOWN_TEXT_BUDGET_IN_BYTES, MICROSOFT_TEAMS_TEXT_MESSAGE_BUDGET_IN_BYTES,
    MICROSOFT_TEAMS_TRUNCATED_TEXT_NOTE, SLACK_HEADER_TEXT_MAX_LENGTH, SLACK_MARKDOWN_MAX_LENGTH,
    SLACK_MAX_BLOCKS_PER_MESSAGE, SLACK_MAX_BLOCKS_PER_MODAL, SLACK_MAX_IMAGES_PER_MESSAGE,
    SLACK_MAX_IMAGE_BYTES_PER_MESSAGE, SLACK_MAX_SECTIONS_PER_MARKDOWN_BLOCK,
    SLACK_SECTION_TEXT_MAX_LENGTH, SLACK_TRUNCATED_SECTION_NOTE, TEAMS_MAX_IMAGES_PER_CARD,
    TEAMS_MAX_IMAGE_BYTES, TEAMS_MAX_IMAGE_BYTES_PER_CARD, TRUNCATED_NAME_NOTE,
    TRUNCATED_TEXT_NOTE, TRUNCATED_TEXT_NOTE_PLAIN,
};
pub use guards::{
    clamp_markdown_image_width, cut_to_length, floor_char_boundary, get_base64_runs,
    get_inline_character_count, get_inline_image_type_of_base64,
    get_marked_definition_address_start, get_marked_line_work, get_marked_link_end,
    get_word_punctuation_work, has_over_long_line, has_video_file_extension, hold_back_base64_data,
    hold_back_over_long_lines, hold_back_over_long_lines_for, hold_back_over_long_runs,
    hold_back_over_long_text, hold_back_over_long_text_for, hold_back_slow_markdown,
    is_base64_byte, is_continuation_line, is_data_url, is_inline_image_data_uri_prefix,
    is_markdown_video_url, may_hold_back, measure_slow_markdown_code_blocks,
    measure_slow_markdown_runs, parse_inline_image_data_uri, parse_markdown_image_size,
    parse_markdown_image_width, parse_markdown_video_url, resolve_video_mime_type,
    sniff_raster_image_magic, with_markdown_image_size, with_markdown_video_fragment, Base64Run,
    ChatInlineImage, ChatInlineImages, ChatMarkdownPiece, ChatMarkdownSplit, DataUrlUse,
    DataUrlUseKind, InlineImageDataUri, InlineImageMimeType, LinkDefinition, MarkdownDataUrlUses,
    MarkdownDataUrls, MarkedLineWork, OverLongTextParser, ParagraphLine, ParsedMarkdownImageSize,
    ParsedMarkdownVideoUrl, SlowMarkdownCodeBlock, SlowMarkdownLimits, SlowMarkdownRun,
    CHAT_IMAGE_PLACEHOLDER, EMAIL_SLOW_MARKDOWN_LIMITS, HELD_BASE64_MIN_LENGTH,
    MARKDOWN_UPLOADING_VIDEO_URL_PREFIX, MARKED_LIST_LINE_SHARE, MARKED_MASKED_ITEM_SHARE,
    MARKED_TAIL_READING_SHARE, MAX_DATA_URL_USE_TEXT_LENGTH, MAX_LABEL_LENGTH,
    MAX_MARKDOWN_IMAGE_WIDTH_PX, MAX_MARKED_LABEL_LENGTH, MAX_OPEN_LABELS,
    MIN_INTERACTIVE_IMAGE_WIDTH_PX, MIN_MARKDOWN_IMAGE_WIDTH_PX, OVER_LONG_GROUP_MIN_LENGTH,
    OVER_LONG_LINE_KEPT_LENGTH, OVER_LONG_LINE_LENGTH, OVER_LONG_RUN_LENGTH,
    SLACK_SLOW_MARKDOWN_LIMITS, SLOW_MARKDOWN_MAX_INLINE_WORK, SLOW_MARKDOWN_MAX_NESTING_DEPTH,
    SLOW_MARKDOWN_MIN_LENGTH, VIDEO_FILE_EXTENSIONS, VIEWER_SLOW_MARKDOWN_LIMITS,
};
pub use named_links::with_addresses_in_place;
pub use plain::{convert_to_plain_text, first_paragraphs, links_as_labels};
pub use visitors::{description_for_visitors, FIRST_COMMANDS_HEADING, OPENSTACK_REACH_HEADING};
