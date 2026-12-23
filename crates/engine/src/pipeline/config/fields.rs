use crate::pipeline::config::diagnostic::{ConfigDiagnostic, Found};
use crate::pipeline::config::model::{ConfigMap, ConfigValue};
use crate::pipeline::config::source::ConfigSource;
use crate::pipeline::config::span::{Span, Spanned};
use crate::pipeline::config::tree::{Node, NodeValue};
use std::collections::HashSet;
use std::rc::Rc;

pub(super) struct Field<'n> {
  pub(super) key: &'n str,
  pub(super) key_span: Span,
  pub(super) value: &'n Node,
}

fn entries<'n>(pairs: &'n [(Rc<Node>, Rc<Node>)], src: &ConfigSource) -> Result<Vec<Field<'n>>, ConfigDiagnostic> {
  let mut fields = Vec::with_capacity(pairs.len());
  for (key, value) in pairs {
    let NodeValue::Scalar(text) = &key.value else {
      return Err(ConfigDiagnostic::invalid_key(src, key.span));
    };
    fields.push(Field {
      key: text,
      key_span: key.span,
      value,
    });
  }
  Ok(fields)
}

fn unique_entries<'n>(pairs: &'n [(Rc<Node>, Rc<Node>)], src: &ConfigSource) -> Result<Vec<Field<'n>>, ConfigDiagnostic> {
  let fields = entries(pairs, src)?;
  let mut seen = HashSet::with_capacity(fields.len());
  for field in &fields {
    if !seen.insert(field.key) {
      return Err(ConfigDiagnostic::duplicate_key(src, field.key, field.key_span));
    }
  }
  Ok(fields)
}

pub(super) fn fields<'n>(node: &'n Node, context: &str, src: &ConfigSource) -> Result<Vec<Field<'n>>, ConfigDiagnostic> {
  let NodeValue::Map(pairs) = &node.value else {
    return Err(ConfigDiagnostic::expected_mapping(src, context, node.span));
  };
  unique_entries(pairs, src)
}

impl<'n> Field<'n> {
  fn wrong_shape(&self, expected: &str, src: &ConfigSource) -> ConfigDiagnostic {
    ConfigDiagnostic::wrong_shape(src, self.key, expected, Found::from(&self.value.value), self.value.span)
  }

  pub(super) fn mapping(&self, expected: &str, src: &ConfigSource) -> Result<Vec<Field<'n>>, ConfigDiagnostic> {
    let NodeValue::Map(pairs) = &self.value.value else {
      return Err(self.wrong_shape(expected, src));
    };
    unique_entries(pairs, src)
  }

  pub(super) fn config_map(&self, src: &ConfigSource) -> Result<ConfigMap, ConfigDiagnostic> {
    let NodeValue::Map(pairs) = &self.value.value else {
      return Err(self.wrong_shape("a mapping", src));
    };
    config_entries(pairs, src)
  }

  pub(super) fn sequence(&self, expected: &str, src: &ConfigSource) -> Result<&'n [Rc<Node>], ConfigDiagnostic> {
    match &self.value.value {
      NodeValue::Seq(items) => Ok(items),
      _ => Err(self.wrong_shape(expected, src)),
    }
  }

  pub(super) fn text(&self, expected: &str, src: &ConfigSource) -> Result<&'n str, ConfigDiagnostic> {
    match &self.value.value {
      NodeValue::Scalar(raw) => Ok(raw),
      _ => Err(self.wrong_shape(expected, src)),
    }
  }

  pub(super) fn text_list(&self, src: &ConfigSource) -> Result<Vec<String>, ConfigDiagnostic> {
    match &self.value.value {
      NodeValue::Scalar(raw) => Ok(vec![raw.clone()]),
      NodeValue::Seq(items) => {
        let mut list = Vec::with_capacity(items.len());
        for item in items {
          let NodeValue::Scalar(raw) = &item.value else {
            return Err(ConfigDiagnostic::wrong_shape(
              src,
              self.key,
              "a string in each item",
              Found::from(&item.value),
              item.span,
            ));
          };
          list.push(raw.clone());
        }
        Ok(list)
      }
      _ => Err(self.wrong_shape("a string or a sequence of strings", src)),
    }
  }
}

fn config_entries(pairs: &[(Rc<Node>, Rc<Node>)], src: &ConfigSource) -> Result<ConfigMap, ConfigDiagnostic> {
  let mut config = ConfigMap::with_capacity(pairs.len());
  for field in entries(pairs, src)? {
    config.insert(field.key.to_owned(), to_config_value(field.value, src)?);
  }
  Ok(config)
}

fn to_config_value(node: &Node, src: &ConfigSource) -> Result<Spanned<ConfigValue>, ConfigDiagnostic> {
  let value = match &node.value {
    NodeValue::Null => ConfigValue::Null,
    NodeValue::Scalar(raw) => ConfigValue::String(raw.clone()),
    NodeValue::Seq(items) => {
      let mut list = Vec::with_capacity(items.len());
      for item in items {
        list.push(to_config_value(item, src)?);
      }
      ConfigValue::List(list)
    }
    NodeValue::Map(pairs) => ConfigValue::Map(config_entries(pairs, src)?),
  };
  Ok(Spanned::new(value, node.span))
}
