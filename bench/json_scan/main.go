package main

import "fmt"

const (
	tokObj = iota
	tokArr
	tokStr
	tokNum
	tokBool
	tokNull
	tokPunct
)

func isNumChar(b byte) bool {
	return (b >= '0' && b <= '9') || b == '.' || b == '-' || b == '+' || b == 'e' || b == 'E'
}

func scanOnce(data []byte) [7]int64 {
	n := len(data)
	i := 0
	var objs, arrs, strs, strBytes, nums, bools, nulls int64

	for i < n {
		b := data[i]
		if b == ' ' || b == '\t' || b == '\n' || b == '\r' {
			i++
			continue
		}
		kind := tokPunct
		var slen int64
		switch {
		case b == '{':
			i++
			kind = tokObj
		case b == '[':
			i++
			kind = tokArr
		case b == '}' || b == ']' || b == ':' || b == ',':
			i++
			kind = tokPunct
		case b == '"':
			i++
			start := i
			for i < n {
				c := data[i]
				if c == '\\' {
					i += 2
				} else if c == '"' {
					break
				} else {
					i++
				}
			}
			slen = int64(i - start)
			if i < n {
				i++
			}
			kind = tokStr
		case b == 't':
			i += 4
			kind = tokBool
		case b == 'f':
			i += 5
			kind = tokBool
		case b == 'n':
			i += 4
			kind = tokNull
		default:
			for i < n && isNumChar(data[i]) {
				i++
			}
			kind = tokNum
		}

		switch kind {
		case tokObj:
			objs++
		case tokArr:
			arrs++
		case tokStr:
			strs++
			strBytes += slen
		case tokNum:
			nums++
		case tokBool:
			bools++
		case tokNull:
			nulls++
		}
	}
	return [7]int64{objs, arrs, strs, strBytes, nums, bools, nulls}
}

func main() {
	doc := []byte(`{"id":1042,"user":"aino","active":true,"score":98.5,"note":"hello \"sisu\"","tags":["fast","safe","native"],"meta":null,"ok":false}`)
	var totals [7]int64
	for r := 0; r < 1200000; r++ {
		c := scanOnce(doc)
		for j := 0; j < 7; j++ {
			totals[j] += c[j]
		}
	}
	fmt.Printf("%d %d %d %d %d %d %d\n",
		totals[0], totals[1], totals[2], totals[3], totals[4], totals[5], totals[6])
}
