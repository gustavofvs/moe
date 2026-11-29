import unittest

from stats import moving_average


class Hidden(unittest.TestCase):
    def test_k_one(self):
        self.assertEqual(moving_average([5, 6], 1), [5.0, 6.0])

    def test_too_short(self):
        self.assertEqual(moving_average([1], 2), [])

    def test_bad_k(self):
        with self.assertRaises(ValueError):
            moving_average([1, 2], 0)
