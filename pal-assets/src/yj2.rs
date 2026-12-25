//! Safe, pure-Rust YJ2 decompressor.
//!
//! YJ2 is the Win95/98-era compression used by later PAL releases. Unlike
//! YJ_1 it carries no `YJ_1` signature: the first little-endian `u32` is the
//! decompressed length and the remaining bytes are an adaptive Huffman bit
//! stream over a fixed tree skeleton (leaves `0x000..=0x140`, internal nodes
//! `0x141..=0x280`). The algorithm is a faithful port of SDLPAL `yj1.c`
//! `YJ2_Decompress`, re-expressed with indexed nodes instead of pointers.

/// Number of leaf symbols in the fixed YJ2 tree (`0x000..=0x140`).
const LEAF_COUNT: usize = 0x141;
/// Total node count in the fixed YJ2 tree (`0x000..=0x280`).
const NODE_COUNT: usize = 0x281;
/// Index of the root node.
const ROOT: usize = 0x280;
/// Weight at which the tree is rebalanced by halving all weights.
const REBALANCE_WEIGHT: u16 = 0x8000;

/// Distance/length lookup for back-reference copies (SDLPAL `yj2_data1`).
const DATA1: [u8; 0x100] = [
    0x3f, 0x0b, 0x17, 0x03, 0x2f, 0x0a, 0x16, 0x00, 0x2e, 0x09, 0x15, 0x02, 0x2d, 0x01, 0x08, 0x00,
    0x3e, 0x07, 0x14, 0x03, 0x2c, 0x06, 0x13, 0x00, 0x2b, 0x05, 0x12, 0x02, 0x2a, 0x01, 0x04, 0x00,
    0x3d, 0x0b, 0x11, 0x03, 0x29, 0x0a, 0x10, 0x00, 0x28, 0x09, 0x0f, 0x02, 0x27, 0x01, 0x08, 0x00,
    0x3c, 0x07, 0x0e, 0x03, 0x26, 0x06, 0x0d, 0x00, 0x25, 0x05, 0x0c, 0x02, 0x24, 0x01, 0x04, 0x00,
    0x3b, 0x0b, 0x17, 0x03, 0x23, 0x0a, 0x16, 0x00, 0x22, 0x09, 0x15, 0x02, 0x21, 0x01, 0x08, 0x00,
    0x3a, 0x07, 0x14, 0x03, 0x20, 0x06, 0x13, 0x00, 0x1f, 0x05, 0x12, 0x02, 0x1e, 0x01, 0x04, 0x00,
    0x39, 0x0b, 0x11, 0x03, 0x1d, 0x0a, 0x10, 0x00, 0x1c, 0x09, 0x0f, 0x02, 0x1b, 0x01, 0x08, 0x00,
    0x38, 0x07, 0x0e, 0x03, 0x1a, 0x06, 0x0d, 0x00, 0x19, 0x05, 0x0c, 0x02, 0x18, 0x01, 0x04, 0x00,
    0x37, 0x0b, 0x17, 0x03, 0x2f, 0x0a, 0x16, 0x00, 0x2e, 0x09, 0x15, 0x02, 0x2d, 0x01, 0x08, 0x00,
    0x36, 0x07, 0x14, 0x03, 0x2c, 0x06, 0x13, 0x00, 0x2b, 0x05, 0x12, 0x02, 0x2a, 0x01, 0x04, 0x00,
    0x35, 0x0b, 0x11, 0x03, 0x29, 0x0a, 0x10, 0x00, 0x28, 0x09, 0x0f, 0x02, 0x27, 0x01, 0x08, 0x00,
    0x34, 0x07, 0x0e, 0x03, 0x26, 0x06, 0x0d, 0x00, 0x25, 0x05, 0x0c, 0x02, 0x24, 0x01, 0x04, 0x00,
    0x33, 0x0b, 0x17, 0x03, 0x23, 0x0a, 0x16, 0x00, 0x22, 0x09, 0x15, 0x02, 0x21, 0x01, 0x08, 0x00,
    0x32, 0x07, 0x14, 0x03, 0x20, 0x06, 0x13, 0x00, 0x1f, 0x05, 0x12, 0x02, 0x1e, 0x01, 0x04, 0x00,
    0x31, 0x0b, 0x11, 0x03, 0x1d, 0x0a, 0x10, 0x00, 0x1c, 0x09, 0x0f, 0x02, 0x1b, 0x01, 0x08, 0x00,
    0x30, 0x07, 0x0e, 0x03, 0x1a, 0x06, 0x0d, 0x00, 0x19, 0x05, 0x0c, 0x02, 0x18, 0x01, 0x04, 0x00,
];

/// Extra offset-bit width per low nibble (SDLPAL `yj2_data2`).
const DATA2: [u8; 0x10] = [
    0x08, 0x05, 0x06, 0x04, 0x07, 0x05, 0x06, 0x03, 0x07, 0x05, 0x06, 0x04, 0x07, 0x04, 0x05, 0x03,
];

/// One node of the fixed YJ2 Huffman tree, addressed by index.
#[derive(Clone, Copy, Debug)]
struct Node {
    weight: u16,
    value: u16,
    parent: usize,
    left: usize,
    right: usize,
}

/// The adaptive Huffman tree: `nodes[i]` plus `list[symbol] -> node index`.
struct Tree {
    nodes: Vec<Node>,
    list: Vec<usize>,
}

impl Tree {
    /// Build the initial tree: leaves `0x000..=0x140` paired into internal
    /// nodes `0x141..=0x280`, root at `0x280` (SDLPAL `yj2_build_tree`).
    fn new() -> Self {
        let mut nodes = vec![
            Node {
                weight: 1,
                value: 0,
                parent: 0,
                left: 0,
                right: 0,
            };
            NODE_COUNT
        ];
        for node in nodes.iter_mut().enumerate() {
            node.1.value = node.0 as u16;
            node.1.weight = 1;
        }
        nodes[ROOT].parent = ROOT;
        let mut pair_index = 0x141usize;
        let mut leaf_index = 0usize;
        while pair_index <= ROOT {
            let left = leaf_index;
            let right = leaf_index + 1;
            nodes[pair_index].left = left;
            nodes[pair_index].right = right;
            nodes[left].parent = pair_index;
            nodes[right].parent = pair_index;
            nodes[pair_index].weight = nodes[left].weight + nodes[right].weight;
            leaf_index += 2;
            pair_index += 1;
        }
        let list: Vec<usize> = (0..LEAF_COUNT).collect();
        Self { nodes, list }
    }

    /// Increment weights from `value` up to the root, swapping equally-weight
    /// siblings to keep the tree canonical (SDLPAL `yj2_adjust_tree`).
    fn adjust(&mut self, value: usize) {
        let mut node = self.list[value];
        while self.nodes[node].value as usize != ROOT {
            // Find the next node with a strictly greater weight among the
            // physically-adjacent siblings (node + 1, node + 2, ...).
            let mut temp = node + 1;
            while self.nodes[node].weight == self.nodes[temp].weight {
                temp += 1;
            }
            temp -= 1;
            if temp != node {
                let node_parent = self.nodes[node].parent;
                let temp_parent = self.nodes[temp].parent;
                self.nodes[node].parent = temp_parent;
                self.nodes[temp].parent = node_parent;
                let node_value = self.nodes[node].value as usize;
                let temp_value = self.nodes[temp].value as usize;
                if node_value > LEAF_COUNT - 1 {
                    let left = self.nodes[node].left;
                    let right = self.nodes[node].right;
                    self.nodes[left].parent = temp;
                    self.nodes[right].parent = temp;
                } else {
                    self.list[node_value] = temp;
                }
                if temp_value > LEAF_COUNT - 1 {
                    let left = self.nodes[temp].left;
                    let right = self.nodes[temp].right;
                    self.nodes[left].parent = node;
                    self.nodes[right].parent = node;
                } else {
                    self.list[temp_value] = node;
                }
                let (a, b) = if node < temp {
                    self.nodes.split_at_mut(temp)
                } else {
                    self.nodes.split_at_mut(node)
                };
                let (left, right) = if node < temp {
                    (&mut a[node], &mut b[0])
                } else {
                    (&mut a[temp], &mut b[node - temp])
                };
                std::mem::swap(left, right);
                node = temp;
            }
            self.nodes[node].weight += 1;
            node = self.nodes[node].parent;
        }
        self.nodes[node].weight += 1;
    }

    /// Rebalance by halving odd-weighted leaves' ancestors and all weights
    /// when the root reaches `0x8000` (SDLPAL inline rebalance branch).
    fn rebalance_if_needed(&mut self) {
        if self.nodes[ROOT].weight != REBALANCE_WEIGHT {
            return;
        }
        for symbol in 0..LEAF_COUNT {
            if self.nodes[self.list[symbol]].weight & 1 == 1 {
                self.adjust(symbol);
            }
        }
        for node in self.nodes.iter_mut() {
            node.weight >>= 1;
        }
    }
}

/// Read one bit at `pos` from a little-endian bit stream (SDLPAL `yj2_bt`).
fn read_bit(source: &[u8], pos: usize) -> Option<u8> {
    let byte = *source.get(pos >> 3)?;
    Some((byte >> (pos & 7)) & 1)
}

/// Decompress one chunk, auto-detecting the compression version.
///
/// YJ_1 streams start with the `YJ_1` signature; YJ2 streams (Win95/98 releases)
/// carry no signature and begin with a little-endian decompressed length. The
/// signature check makes the two formats unambiguous, so DOS and WIN95 data
/// directories both load through this single entry point.
pub fn decompress_chunk(source: &[u8]) -> Option<Vec<u8>> {
    if source.starts_with(crate::yj1::SIGNATURE) {
        crate::yj1::decompress(source)
    } else {
        decompress(source)
    }
}

/// Return the decompressed length declared by a YJ2 stream, or `None` if the
/// input is too short. YJ2 has no signature, so this only validates length.
pub fn uncompressed_size(source: &[u8]) -> Option<usize> {
    Some(u32::from_le_bytes(source.get(..4)?.try_into().ok()?) as usize)
}

/// Decompress one complete YJ2 stream.
///
/// The first four bytes are the little-endian decompressed length; the rest is
/// an adaptive Huffman bit stream. Returns `None` on truncation, an over-long
/// declared length, or a malformed back-reference.
pub fn decompress(source: &[u8]) -> Option<Vec<u8>> {
    let declared_len = uncompressed_size(source)?;
    let src = source.get(4..)?;
    let mut tree = Tree::new();
    let mut output = Vec::with_capacity(declared_len);
    let mut bit_pos: usize = 0;

    loop {
        // Descend from the root until a leaf is reached.
        let mut node = ROOT;
        while tree.nodes[node].value > (LEAF_COUNT - 1) as u16 {
            let bit = read_bit(src, bit_pos)?;
            node = if bit == 1 {
                tree.nodes[node].right
            } else {
                tree.nodes[node].left
            };
            bit_pos += 1;
        }
        let value = tree.nodes[node].value as usize;

        tree.rebalance_if_needed();
        tree.adjust(value);

        if value > 0xff {
            // Back-reference: 8 low bits, then a variable-width offset.
            let mut temp: u32 = 0;
            let mut i = 0usize;
            while i < 8 {
                temp |= (read_bit(src, bit_pos)? as u32) << i;
                bit_pos += 1;
                i += 1;
            }
            let low = (temp & 0xff) as usize;
            let extra_bits = DATA2[low & 0xf] as usize;
            while i < extra_bits + 6 {
                temp |= (read_bit(src, bit_pos)? as u32) << i;
                bit_pos += 1;
                i += 1;
            }
            temp >>= extra_bits;
            let pos = ((temp & 0x3f) as usize) | (DATA1[low] as usize) << 6;
            if pos == 0xfff {
                break;
            }
            // Copy `value - 0xfd` bytes from `pos` bytes behind the cursor.
            // Byte-by-byte indexing keeps overlapping (RLE-style) copies legal
            // and avoids borrowing `output` immutably while pushing to it.
            let copy_len = value - 0xfd;
            if pos + 1 > output.len() {
                return None;
            }
            let start = output.len() - pos - 1;
            for offset in 0..copy_len {
                let byte = output[start + offset];
                output.push(byte);
            }
        } else {
            output.push(value as u8);
        }

        if output.len() >= declared_len {
            break;
        }
    }

    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uncompressed_size_reads_little_endian_length() {
        let source = [0x00, 0x00, 0x01, 0x00, 0xff];
        assert_eq!(uncompressed_size(&source), Some(0x10000));
        assert_eq!(uncompressed_size(&[0, 0]), None);
    }

    #[test]
    fn decompress_rejects_truncated_stream() {
        // Declared length larger than any plausible output, no bit data.
        let source = [0x00, 0x00, 0x01, 0x00];
        assert!(decompress(&source).is_none());
    }

    #[test]
    fn initial_tree_matches_sdlpal_skeleton() {
        let tree = Tree::new();
        // Leaves 0x000..=0x140 keep their own index and initial weight 1.
        for symbol in 0..LEAF_COUNT {
            assert_eq!(tree.list[symbol], symbol);
            assert_eq!(tree.nodes[symbol].value as usize, symbol);
            assert_eq!(tree.nodes[symbol].weight, 1);
        }
        // Internal nodes pair consecutive leaves.
        assert_eq!(tree.nodes[0x141].left, 0x000);
        assert_eq!(tree.nodes[0x141].right, 0x001);
        assert_eq!(tree.nodes[0x141].weight, 2);
        assert_eq!(tree.nodes[ROOT].value as usize, ROOT);
        assert_eq!(tree.nodes[ROOT].parent, ROOT);
    }

    #[test]
    fn adjust_increments_leaf_and_ancestors() {
        let mut tree = Tree::new();
        // Record the total weight before and after adjusting one leaf.
        let before: u32 = tree.nodes.iter().map(|node| node.weight as u32).sum();
        tree.adjust(0x005);
        let after: u32 = tree.nodes.iter().map(|node| node.weight as u32).sum();
        // Adjusting one symbol increments weights along the root path; the
        // exact node indices may shift due to sibling swaps, so verify the
        // invariant that total weight strictly increases.
        assert!(after > before);
    }

    #[test]
    fn read_bit_extracts_lsb_first() {
        // Byte 0b0000_0001 has bit 0 set.
        let source = [0x01u8];
        assert_eq!(read_bit(&source, 0), Some(1));
        assert_eq!(read_bit(&source, 1), Some(0));
        assert_eq!(read_bit(&source, 8), None);
    }

    /// Decode a real WIN95/98 map chunk when the local game data is present.
    /// Skipped in environments without the copyrighted data directory.
    #[test]
    #[ignore = "requires local data/map.mkf"]
    fn decompresses_real_win95_map_chunk() {
        let Ok(data) = std::fs::read("data/map.mkf") else {
            return;
        };
        let archive = crate::mkf::MkfArchive::new(&data).expect("map.mkf parses");
        let chunk = archive.read_chunk(1).expect("map chunk 1 exists");
        let decompressed = decompress(chunk).expect("YJ2 decompress succeeds");
        assert_eq!(decompressed.len(), 65536);
        // Tile data must not be entirely zero for a real map.
        assert!(decompressed.iter().any(|byte| *byte != 0));
    }
}
